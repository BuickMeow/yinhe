//! Selection operations: select-all and paste.

use std::sync::Arc;

use yinhe_types::MAX_KEY;

use crate::batch_ops;
use crate::history::{NoteDelta, UndoAction};

use super::Document;

impl Document {
    /// 把 PR 选框落成单个矩形，并同步选中集合。
    ///
    /// Riff 重复后使用：选框覆盖“原选区 + 重复范围”，副本和原音符都落在这个
    /// 范围里；`sel_rect` 和 `selected` 必须一起更新，否则可视框和实际选中集
    /// 会错位。
    pub fn set_pr_selection_rect(
        &mut self,
        t0: f64,
        t1: f64,
        key_lo: u8,
        key_hi: u8,
        track_lo: u16,
        track_hi: u16,
    ) {
        let start = t0.round().max(0.0) as u32;
        let end = t1.round().max(t0 + 1.0) as u32;
        self.edit.sel_rect.clear();
        self.edit
            .sel_rect
            .push_rect((t0, t1, key_lo, key_hi), false);
        let fixed = self.selection_key_restriction();
        self.edit.selected.clear_rects();
        self.edit
            .selected
            .add_rect_track_keys(start, end, key_lo, key_hi, track_lo, track_hi, fixed);
    }

    /// 当前 PR 布局下需要固化到框选矩形上的键集合（键域 ∩ 当前可见音阶键）。
    fn selection_key_restriction(&self) -> Option<yinhe_types::KeySet> {
        Some(self.edit.pianoroll_view.layout.editable_keys())
    }

    /// Select all notes in the currently selected track(s) for Piano Roll.
    /// Range: tick 0 → last note end (global), keys 0–MAX_KEY.
    ///
    /// Uses `model.tick_length` (O(1)) instead of scanning all key buckets (O(N)).
    /// Sets `sel_rect.rect` to the full global range so the visual selection box
    /// covers 0 → tick_length, keys 0–MAX_KEY.
    pub fn select_all_pr(&mut self) {
        let model = &self.data.model;
        let max_end = model.tick_length as u32;
        if max_end == 0 {
            return;
        }

        let conductor = self.edit.track_cache.conductor_idx;
        let mut tracks: Vec<u16> = if self.edit.track_selected.is_empty() {
            // 没有预选 track 时，全选所有非 conductor track
            let num_tracks = model.tracks.len() as u16;
            (0..num_tracks).filter(|&t| Some(t) != conductor).collect()
        } else {
            self.edit.track_selected.iter().copied().collect()
        };
        tracks.retain(|&t| {
            Some(t) != conductor
                && !self
                    .edit
                    .track_locked
                    .get(t as usize)
                    .copied()
                    .unwrap_or(false)
        });
        if tracks.is_empty() {
            return;
        }
        // 连续轨道合并成一个矩形。全选通常等价于 1 个 rect，
        // 避免 materialize_pending 对每条轨各扫一遍全部 key 桶（O(轨道数×N)）。
        tracks.sort_unstable();
        tracks.dedup();

        let fixed = self.selection_key_restriction();
        self.edit.selected.clear();
        let mut run_start: Option<u16> = None;
        let mut run_end = 0u16;
        for &track_idx in &tracks {
            match run_start {
                Some(_) if track_idx == run_end.saturating_add(1) => run_end = track_idx,
                Some(start) => {
                    self.edit.selected.add_rect_track_keys(
                        0,
                        max_end + 1,
                        0,
                        MAX_KEY,
                        start,
                        run_end,
                        fixed,
                    );
                    run_start = Some(track_idx);
                    run_end = track_idx;
                }
                None => {
                    run_start = Some(track_idx);
                    run_end = track_idx;
                }
            }
        }
        if let Some(start) = run_start {
            self.edit.selected.add_rect_track_keys(
                0,
                max_end + 1,
                0,
                MAX_KEY,
                start,
                run_end,
                fixed,
            );
        }

        // Update visual sel_rect to show full range (PR uses f64 ticks).
        // 全选是全键选框，但属于用户主动选择（非空区域框选自动切换），
        // 不标记 auto_vertical —— 拖动时仍可上下移动。
        self.edit.sel_rect.rects = vec![(0.0, max_end as f64 + 1.0, 0, MAX_KEY)];
        self.edit.sel_rect.auto_vertical = vec![false];
        // 选中状态在 PR/AR 间互斥，避免切视图后残留另一套选框。
        self.edit.arr_sel_rect.clear();
        self.edit.chan_ar_sel.clear();
    }

    /// PR 点击/拖动钢琴键：选中指定音轨上音高落在 `[key_lo, key_hi]` 的全部音符。
    ///
    /// 与 [`Self::select_all_pr`] 一样用矩形选择表示：tick 覆盖全曲、track 限定为
    /// 当前编辑轨，避免把其他可见轨的同音高音符一起选中。
    pub fn select_key_range_pr(&mut self, track: u16, key_lo: u8, key_hi: u8) {
        let model = &self.data.model;
        let max_end = model.tick_length as u32;
        if max_end == 0 {
            return;
        }
        if Some(track) == self.edit.track_cache.conductor_idx
            || self
                .edit
                .track_locked
                .get(track as usize)
                .copied()
                .unwrap_or(false)
        {
            return;
        }
        let (lo, hi) = (key_lo.min(key_hi), key_lo.max(key_hi));
        let layout = &self.edit.pianoroll_view.layout;
        let mut ks = yinhe_types::KeySet::EMPTY;
        for k in layout.visible_keys_in(lo, hi) {
            ks.insert(k as u8);
        }
        let fixed = Some(ks);
        self.edit.selected.clear();
        self.edit.selected.add_rect_track_keys(
            0,
            max_end.saturating_add(1),
            lo,
            hi,
            track,
            track,
            fixed,
        );
        // 键盘音域选框覆盖全曲：视觉上与「全选」一致，但只命中这一条轨。
        self.edit.sel_rect.rects = vec![(0.0, max_end as f64 + 1.0, lo, hi)];
        self.edit.sel_rect.auto_vertical = vec![false];
        self.edit.arr_sel_rect.clear();
        self.edit.chan_ar_sel.clear();
    }

    /// Select all notes across all tracks for Arrange.
    /// Range: tick 0 → global last note end, keys 0–MAX_KEY, all tracks except conductor.
    pub fn select_all_ar(&mut self) {
        let model = &self.data.model;
        let max_end = model.tick_length as u32;
        if max_end == 0 {
            return;
        }
        let conductor = self.edit.track_cache.conductor_idx;
        let num_tracks = model.tracks.len() as u16;
        let folder_visible = model.folder_visible_mask();

        self.edit.selected.clear();
        // 锁定轨不参与全选；按连续轨道段生成矩形（Selection 的矩形是
        // track_lo..=track_hi 的连续区间）。
        let usable: Vec<u16> = (0..num_tracks)
            .filter(|&t| {
                Some(t) != conductor
                    && folder_visible.get(t as usize).copied().unwrap_or(true)
                    && !self
                        .edit
                        .track_locked
                        .get(t as usize)
                        .copied()
                        .unwrap_or(false)
            })
            .collect();
        let mut run_start: Option<u16> = None;
        let mut run_end: u16 = 0;
        for &t in &usable {
            match run_start {
                Some(_) if t == run_end + 1 => run_end = t,
                Some(start) => {
                    self.edit
                        .selected
                        .add_rect_track(0, max_end + 1, 0, MAX_KEY, start, run_end);
                    run_start = Some(t);
                    run_end = t;
                }
                None => {
                    run_start = Some(t);
                    run_end = t;
                }
            }
        }
        if let Some(start) = run_start {
            self.edit
                .selected
                .add_rect_track(0, max_end + 1, 0, MAX_KEY, start, run_end);
        }
        if usable.is_empty() {
            return;
        }
        // AR 选框：全范围单矩形（含 conductor track），供 AR 视图绘制。
        self.edit.sel_rect.clear();
        self.edit.track_selected.clear();
        self.edit.arr_sel_rect = vec![(0.0, (max_end + 1) as f64, 0, num_tracks as usize - 1)];
        // 通道 AR 选框：全范围 + 全部非 Conductor、非锁定轨道。
        self.edit.chan_ar_sel = vec![crate::edit_state::ChanSelRect {
            t_start: 0.0,
            t_end: (max_end + 1) as f64,
            tracks: usable,
        }];
    }

    /// Paste notes from the clipboard snapshot.
    ///
    /// The clipboard holds an `Arc<YinModel>` snapshot taken at copy time, so
    /// notes edited/deleted/cut after the copy are still pasted. No undo-stack
    /// bridge is needed.
    ///
    /// Returns `(undo action, content tick span)`; the span feeds the
    /// consecutive-paste advance in the UI layer.
    pub fn paste_notes(
        &mut self,
        clipboard: &crate::clipboard::NotesClipboard,
        cursor_tick: f64,
        track_selected: &std::collections::HashSet<u16>,
        mode: crate::clipboard::PasteMode,
    ) -> Option<(UndoAction, u32)> {
        use crate::clipboard::PasteMode;

        if clipboard.is_empty() {
            return None;
        }

        // 第一遍：流式扫源范围（不物化全量；1.64 亿选区下 collect 会多一份 3GB）。
        let mut src_min_start = u32::MAX;
        let mut src_max_end = 0u32;
        let mut src_min_track = u16::MAX;
        let mut src_count = 0usize;
        clipboard.for_each_note(|note, _| {
            src_min_start = src_min_start.min(note.start_tick);
            src_max_end = src_max_end.max(note.end_tick);
            src_min_track = src_min_track.min(note.track);
            src_count += 1;
        });
        if src_count == 0 {
            return None;
        }
        let span = src_max_end.saturating_sub(src_min_start);

        // AtCursor/Flipped 以光标为基准；AtOriginal 保持源坐标。
        let offset = cursor_tick as i64 - src_min_start as i64;

        // Calculate track offset: first selected track - min source track.
        // If no track is selected, keep original track positions.
        // AtOriginal 完全原位，不做轨道偏移。
        // Conductor（Master）轨不能作为粘贴目标：从目标集合里排除。
        let conductor = self.edit.track_cache.conductor_idx;
        let track_offset: i32 = if !track_selected.is_empty() && mode != PasteMode::AtOriginal {
            match track_selected
                .iter()
                .filter(|&&t| Some(t) != conductor)
                .min()
                .copied()
            {
                Some(first_selected) => first_selected as i32 - src_min_track as i32,
                None => 0,
            }
        } else {
            0
        };

        let allow_overlap = self.edit.allow_overlapping_notes;
        let model = Arc::make_mut(&mut self.data.model);
        let mut next_id = model.alloc_note_id_range(u32::try_from(src_count).ok()?)?;

        // 第二遍：一次遍历同时构建「按 key 分组的插入批次」与「undo 的 after」，
        // 两者内容同源但不共享（insert_batch 会消耗分组表）。
        let mut new_by_key: std::collections::HashMap<u8, Vec<yinhe_types::Note>> =
            std::collections::HashMap::new();
        let mut after: Vec<(yinhe_types::Note, u8)> = Vec::with_capacity(src_count);
        clipboard.for_each_note(|note, key| {
            if Some(note.track) == conductor {
                return;
            }
            let (new_start, new_end) = match mode {
                PasteMode::AtOriginal => (note.start_tick, note.end_tick),
                PasteMode::AtCursor => (
                    (note.start_tick as i64 + offset).max(0) as u32,
                    (note.end_tick as i64 + offset).max(0) as u32,
                ),
                PasteMode::Flipped => {
                    // 时间镜像：新起点 = 光标 + (跨度 - (源终点 - 源最早起点))，
                    // 音高/力度/gate 不变。
                    let gate = note.end_tick.saturating_sub(note.start_tick) as i64;
                    let mirrored = cursor_tick as i64 + span as i64
                        - (note.end_tick as i64 - src_min_start as i64);
                    let ns = mirrored.max(0) as u32;
                    (ns, ns.saturating_add(gate as u32))
                }
            };
            let new_track = (note.track as i32 + track_offset).clamp(0, u16::MAX as i32) as u16;
            // 兜底：任何情况下都不把音符粘贴到 Conductor（Master）轨。
            if Some(new_track) == conductor {
                return;
            }
            // 「允许新重叠音符」关闭：粘贴副本与已有音符重叠 → 跳过该副本。
            // 检查在批量插入前进行，批次内部互不影响（含剪贴板源音符）。
            if !allow_overlap
                && batch_ops::has_overlapping_note(model, new_track, key, new_start, new_end)
            {
                return;
            }
            let new_note = yinhe_types::Note {
                id: {
                    let id = next_id;
                    next_id = next_id.saturating_add(1);
                    id
                },
                start_tick: new_start,
                end_tick: new_end,
                velocity: note.velocity,
                track: new_track,
            };
            new_by_key.entry(key).or_default().push(new_note);
            after.push((new_note, key));
        });

        if new_by_key.is_empty() {
            return None;
        }

        batch_ops::insert_batch(model, new_by_key);

        // Update selection to cover pasted notes.
        self.edit.selected.clear();
        let max_end = after.iter().map(|(n, _)| n.end_tick).max().unwrap_or(0);
        let min_tick = after.iter().map(|(n, _)| n.start_tick).min().unwrap_or(0);
        let mut track_lo = u16::MAX;
        let mut track_hi = 0u16;
        for (n, _) in &after {
            track_lo = track_lo.min(n.track);
            track_hi = track_hi.max(n.track);
        }
        self.edit
            .selected
            .add_rect_track(min_tick, max_end + 1, 0, MAX_KEY, track_lo, track_hi);
        // 选区精确跟随粘贴出的副本（新 id），bbox 内的其他音符不纳入。
        self.edit
            .selected
            .set_members(after.iter().map(|(n, _)| n.id));

        self.data.rebuild_model_dirty();
        Some((
            UndoAction::Notes(NoteDelta {
                before: vec![],
                after,
            }),
            span,
        ))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::{NotesClipboard, PasteMode};
    use crate::document::Document;
    use yinhe_core::{ConductorData, NoteEvent, TrackData, YinModel};

    fn make_doc() -> Document {
        let model = YinModel {
            conductor: Arc::new(ConductorData::default()),
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        Document {
            data: crate::project_data::ProjectData::new(
                Arc::new(model),
                Default::default(),
                Default::default(),
            ),
            edit: crate::edit_state::EditState {
                track_visible: vec![true],
                track_pianoroll_visible: vec![true],
                ..Default::default()
            },
            history: crate::history::UndoStack::new(),
            file_name: "test".into(),
            file_path: None,
            mixer: Default::default(),
            mixer_dirty: false,
            mixer_revision: 0,
            doc_id: 0,
            density: Default::default(),
            density_pr: Default::default(),
        }
    }

    fn add(doc: &mut Document, start: u32, end: u32, key: u8) {
        doc.add_note(
            0,
            NoteEvent {
                id: 0,
                start_tick: start,
                end_tick: end,
                key,
                velocity: 100,
            },
        );
    }

    /// 用当前文档模型 + 指定选框构造剪贴板快照。
    fn clipboard_with(doc: &Document, selection: yinhe_core::Selection) -> NotesClipboard {
        NotesClipboard::from_snapshot(doc.data.model.clone(), selection)
    }

    #[test]
    fn set_pr_selection_rect_replaces_box_and_members() {
        let mut doc = make_doc();
        doc.edit.sel_rect.push_rect((0.0, 100.0, 0, 127), false);
        doc.edit.selected.add_rect_track(0, 100, 0, 127, 0, 0);
        doc.set_pr_selection_rect(0.0, 400.0, 50, 70, 0, 0);
        assert_eq!(doc.edit.sel_rect.rects, vec![(0.0, 400.0, 50, 70)]);
        assert!(!doc.edit.sel_rect.has_preview_rects());
        assert_eq!(doc.edit.selected.rects, vec![(0, 400, 50, 70, 0, 0)]);
    }

    /// 锁定轨不参与全选（否则锁定后 Ctrl+A + Delete 仍能删掉它）。
    #[test]
    fn select_all_skips_locked_tracks() {
        let mut doc = make_doc();
        {
            let model = Arc::make_mut(&mut doc.data.model);
            model.tracks.push(Arc::new(TrackData::new(1, 1)));
            model.rebuild();
        }
        doc.edit.track_visible = vec![true, true];
        doc.edit.track_pianoroll_visible = vec![true, true];
        doc.edit.track_locked = vec![false, true];
        add(&mut doc, 100, 200, 60);
        doc.add_note(
            1,
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 200,
                key: 60,
                velocity: 100,
            },
        );

        doc.select_all_pr();

        assert!(
            doc.edit
                .selected
                .rects
                .iter()
                .all(|r| !(r.4 <= 1 && 1 <= r.5)),
            "锁定轨不能被全选选中"
        );
        assert!(
            doc.edit.selected.rects.iter().any(|r| r.4 == 0),
            "未锁定轨应被选中"
        );
    }

    #[test]
    fn select_all_pr_merges_contiguous_tracks() {
        let mut doc = make_doc();
        {
            let model = Arc::make_mut(&mut doc.data.model);
            model.tracks.push(Arc::new(TrackData::new(1, 1)));
            model.tracks.push(Arc::new(TrackData::new(2, 2)));
            model.rebuild();
        }
        doc.edit.track_visible = vec![true, true, true];
        doc.edit.track_pianoroll_visible = vec![true, true, true];
        doc.edit.track_locked = vec![false, false, false];
        add(&mut doc, 0, 100, 60);

        doc.select_all_pr();

        assert_eq!(
            doc.edit.selected.rects.len(),
            1,
            "连续轨道应合并成一个矩形，避免物化时按轨重复扫描 key 桶"
        );
        let (_, _, _, _, tr_lo, tr_hi) = doc.edit.selected.rects[0];
        assert_eq!((tr_lo, tr_hi), (0, 2));
    }

    #[test]
    fn key_range_selection_targets_one_track_and_key_range() {
        let mut doc = make_doc();
        {
            let model = Arc::make_mut(&mut doc.data.model);
            model.tracks.push(Arc::new(TrackData::new(1, 1)));
            model.rebuild();
        }
        doc.edit.track_visible = vec![true, true];
        doc.edit.track_pianoroll_visible = vec![true, true];
        doc.edit.track_locked = vec![false, false];
        add(&mut doc, 0, 100, 60);
        add(&mut doc, 0, 100, 72); // 音高范围外
        doc.add_note(
            1,
            NoteEvent {
                id: 0,
                start_tick: 0,
                end_tick: 100,
                key: 60,
                velocity: 100,
            },
        );

        doc.select_key_range_pr(0, 64, 60);

        assert_eq!(doc.edit.selected.rects.len(), 1);
        let (t0, t1, lo, hi, track_lo, track_hi) = doc.edit.selected.rects[0];
        assert_eq!((lo, hi), (60, 64), "键范围应按 lo/hi 归一化");
        assert_eq!((track_lo, track_hi), (0, 0), "只选中点击的编辑轨");
        assert_eq!(t0, 0);
        assert!(t1 > 100, "选择范围应覆盖全曲");
        assert_eq!(doc.edit.sel_rect.rects.len(), 1);
        assert_eq!(doc.edit.sel_rect.rects[0].2, 60);
        assert_eq!(doc.edit.sel_rect.rects[0].3, 64);
    }

    /// 与已有音符重叠的粘贴副本跳过，其余正常插入。
    #[test]
    fn paste_skips_overlapping_notes_when_disallowed() {
        let mut doc = make_doc();
        add(&mut doc, 100, 200, 60); // 源 A
        add(&mut doc, 100, 150, 62); // 源 B
        add(&mut doc, 450, 550, 60); // 占位 C（粘贴目标区）
        doc.edit.allow_overlapping_notes = false;

        // 剪贴板 = 源音符所在选框（只含 A、B）
        let mut selection = yinhe_core::Selection::default();
        selection.add_rect_track(100, 201, 60, 62, 0, 0);
        let clipboard = clipboard_with(&doc, selection);

        // 粘贴到 400：A 副本 [400,500) 与 C 相交 → 跳过；B 副本 k62 [400,450) → 插入
        let (action, span) = doc
            .paste_notes(
                &clipboard,
                400.0,
                &std::collections::HashSet::new(),
                PasteMode::AtCursor,
            )
            .expect("应有部分副本插入");
        assert_eq!(span, 100, "跨度 = 源内容 max_end - min_start");
        match action {
            UndoAction::Notes(delta) => {
                assert_eq!(delta.after.len(), 1, "只有 B 的副本被插入");
                assert_eq!(delta.after[0].1, 62);
            }
            other => panic!("期望 UndoAction::Notes，实际 {other:?}"),
        }
        assert_eq!(doc.data.model.notes[60].len(), 2, "k60 只有 A 和 C");
        assert_eq!(doc.data.model.notes[62].len(), 2, "B 及其副本");
    }

    /// 副本全被拦时返回 None，模型不变。
    #[test]
    fn paste_all_blocked_returns_none() {
        let mut doc = make_doc();
        add(&mut doc, 100, 200, 60); // 源 A
        add(&mut doc, 450, 550, 60); // 占位 C（与 A 的副本 [400,500) 相交）
        doc.edit.allow_overlapping_notes = false;

        let mut selection = yinhe_core::Selection::default();
        selection.add_rect_track(100, 201, 60, 60, 0, 0);
        let clipboard = clipboard_with(&doc, selection);
        assert!(
            doc.paste_notes(
                &clipboard,
                400.0,
                &std::collections::HashSet::new(),
                PasteMode::AtCursor
            )
            .is_none(),
            "副本全被拦时应返回 None"
        );
        assert_eq!(doc.data.model.notes[60].len(), 2, "模型不应变化");
    }

    /// 默认允许重叠：粘贴照常（现状行为）。
    #[test]
    fn paste_allows_overlap_by_default() {
        let mut doc = make_doc();
        add(&mut doc, 100, 200, 60);
        add(&mut doc, 450, 550, 60);
        let mut selection = yinhe_core::Selection::default();
        selection.add_rect_track(100, 201, 60, 60, 0, 0);
        let clipboard = clipboard_with(&doc, selection);
        assert!(
            doc.paste_notes(
                &clipboard,
                400.0,
                &std::collections::HashSet::new(),
                PasteMode::AtCursor
            )
            .is_some(),
            "默认应允许重叠粘贴"
        );
        assert_eq!(doc.data.model.notes[60].len(), 3);
    }

    /// 快照语义：复制后源音符被删除（等同 cut），粘贴内容不受影响。
    #[test]
    fn paste_uses_snapshot_after_source_deleted() {
        let mut doc = make_doc();
        add(&mut doc, 100, 200, 60);

        let mut selection = yinhe_core::Selection::default();
        selection.add_rect_track(100, 201, 60, 60, 0, 0);
        let clipboard = clipboard_with(&doc, selection);

        doc.edit.selected.add_rect_track(100, 201, 60, 60, 0, 0);
        doc.delete_selected();
        assert_eq!(doc.data.model.notes[60].len(), 0, "源已删除");

        assert!(
            doc.paste_notes(
                &clipboard,
                400.0,
                &std::collections::HashSet::new(),
                PasteMode::AtCursor
            )
            .is_some(),
            "源删除后仍应从快照粘贴"
        );
        assert_eq!(doc.data.model.notes[60].len(), 1);
        let pasted = &doc.data.model.notes[60].get(0).unwrap();
        assert_eq!(pasted.start_tick, 400);
        assert_eq!(pasted.end_tick, 500);
    }

    /// 快照语义：跨文档粘贴使用源文档复制时刻的内容。
    #[test]
    fn paste_across_documents_uses_source_snapshot() {
        let mut src = make_doc();
        add(&mut src, 100, 200, 60);
        let mut selection = yinhe_core::Selection::default();
        selection.add_rect_track(100, 201, 60, 60, 0, 0);
        let clipboard = clipboard_with(&src, selection);

        let mut dst = make_doc();
        // 目标文档同坐标区没有音符；若旧实现「重查当前文档」会粘空。
        assert!(
            dst.paste_notes(
                &clipboard,
                300.0,
                &std::collections::HashSet::new(),
                PasteMode::AtCursor
            )
            .is_some(),
            "跨文档粘贴应使用源快照"
        );
        assert_eq!(dst.data.model.notes[60].len(), 1);
        assert_eq!(dst.data.model.notes[60].get(0).unwrap().start_tick, 300);
    }

    /// 原位置粘贴：保持源坐标，忽略光标与目标轨道。
    #[test]
    fn paste_at_original_keeps_source_coordinates() {
        let mut doc = make_doc();
        add(&mut doc, 100, 200, 60);
        let mut selection = yinhe_core::Selection::default();
        selection.add_rect_track(100, 201, 60, 60, 0, 0);
        let clipboard = clipboard_with(&doc, selection);

        doc.edit.selected.clear();
        doc.paste_notes(
            &clipboard,
            9999.0,
            &std::collections::HashSet::new(),
            PasteMode::AtOriginal,
        )
        .expect("原位置粘贴应成功");

        let notes = &doc.data.model.notes[60];
        assert_eq!(notes.len(), 2);
        assert!(
            notes
                .iter()
                .any(|n| n.start_tick == 100 && n.end_tick == 200),
            "源坐标应保持不变"
        );
    }

    /// 翻转粘贴：tick 轴镜像，声部前后顺序反转，gate 不变。
    #[test]
    fn paste_flipped_mirrors_time_axis() {
        let mut doc = make_doc();
        add(&mut doc, 100, 150, 60); // A：靠前、短
        add(&mut doc, 180, 200, 62); // B：靠后
        let mut selection = yinhe_core::Selection::default();
        selection.add_rect_track(100, 201, 60, 62, 0, 0);
        let clipboard = clipboard_with(&doc, selection);

        doc.edit.selected.clear();
        doc.paste_notes(
            &clipboard,
            400.0,
            &std::collections::HashSet::new(),
            PasteMode::Flipped,
        )
        .expect("翻转粘贴应成功");

        // span = 100（100..200）。A 镜像后 [450,500)，B 镜像后 [400,420)。
        let a = doc.data.model.notes[60]
            .iter()
            .find(|n| n.start_tick >= 400)
            .expect("A 的镜像副本");
        assert_eq!((a.start_tick, a.end_tick), (450, 500));
        let b = doc.data.model.notes[62]
            .iter()
            .find(|n| n.start_tick >= 400)
            .expect("B 的镜像副本");
        assert_eq!((b.start_tick, b.end_tick), (400, 420));
    }

    /// 回归：即使 track_selected 里包含 Conductor（Master）轨，粘贴也不能把
    /// 音符落到 conductor 上（历史 bug：复制粘贴可错粘到 conductor）。
    #[test]
    fn paste_never_targets_conductor() {
        let mut doc = Document::empty();
        assert_eq!(
            doc.edit.track_cache.conductor_idx,
            Some(0),
            "empty 应识别 conductor"
        );
        // 在 track 1 放一个音符并复制。
        doc.add_note(
            1,
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 200,
                key: 60,
                velocity: 100,
            },
        );
        let mut selection = yinhe_core::Selection::default();
        selection.add_rect_track(100, 201, 60, 60, 1, 1);
        let clipboard = clipboard_with(&doc, selection);

        // 目标集合里只有 conductor（历史 bug 路径）。
        let mut tracks = std::collections::HashSet::new();
        tracks.insert(0u16);
        let res = doc.paste_notes(&clipboard, 400.0, &tracks, PasteMode::AtCursor);

        assert!(
            doc.data.model.notes_for_track(0).next().is_none(),
            "绝不允许音符粘贴到 Conductor 轨"
        );
        // conductor 被排除后无有效目标轨 → 回退原位轨（track 1），仍正常粘贴。
        assert!(
            doc.data
                .model
                .notes_for_track(1)
                .any(|n| n.start_tick == 400),
            "应回退到原轨 track 1"
        );
        assert!(res.is_some(), "仍应产生粘贴结果");
    }
}
