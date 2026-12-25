//! Selection operations: select-all and paste.

use std::sync::Arc;

use yinhe_types::{MAX_KEY, MirinaeRegion, RegionId};

use crate::batch_ops;
use crate::history::{NoteDelta, RegionDelta, UndoAction};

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

    /// PR 轨道是否属于全选可编辑范围：
    /// 存在、非 Conductor、MIDI 轨、PR 可见且未锁定。
    fn pr_selectable_track(&self, track: u16) -> bool {
        let Some(data) = self.data.model.tracks.get(track as usize) else {
            return false;
        };
        Some(track) != self.edit.track_cache.conductor_idx
            && data.kind == yinhe_core::TrackKind::Midi
            && self
                .edit
                .track_pianoroll_visible
                .get(track as usize)
                .copied()
                .unwrap_or(true)
            && !self
                .edit
                .track_locked
                .get(track as usize)
                .copied()
                .unwrap_or(false)
    }

    /// 全选指定候选轨道中可编辑的 PR 音符。
    /// 返回是否实际改变了选区；无有效候选轨时保持原选区不变。
    fn select_all_pr_candidates(&mut self, candidates: impl IntoIterator<Item = u16>) -> bool {
        let max_end = self.data.model.view_tick_length().min(u32::MAX as u64) as u32;
        if max_end == 0 {
            return false;
        }
        let mut tracks: Vec<u16> = candidates
            .into_iter()
            .filter(|&track| self.pr_selectable_track(track))
            .collect();
        if tracks.is_empty() {
            return false;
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
        // 全选同时纳入这些轨上的 MIRINAE 永久区域（显式 RegionId 成员）。
        let region_ids: Vec<RegionId> = self
            .data
            .model
            .regions
            .values()
            .filter(|r| {
                tracks.contains(&r.track)
                    && r.geometry
                        .start_point()
                        .is_some_and(|(t, _)| t >= 0.0 && t <= max_end as f64 + 1.0)
            })
            .map(|r| r.id)
            .collect();
        self.edit.selected.set_region_members(region_ids);
        // 选中状态在 PR/AR 间互斥，避免切视图后残留另一套选框。
        self.edit.arr_sel_rect.clear();
        self.edit.chan_ar_sel.clear();
        for panel in self
            .edit
            .controller_panels
            .iter_mut()
            .chain(self.edit.arr_am_views.values_mut())
        {
            if !panel.anchor_sel_rects.is_empty() || panel.anchor_members.is_some() {
                panel.clear_anchor_selection();
                panel.materialized_anchor_rects = 0;
                panel.dirty = true;
            }
        }
        true
    }

    /// PR 全选：只全选当前选中的有效音轨（非 Conductor、MIDI、PR 可见、未锁定）。
    ///
    /// 没有选中音轨或选中轨道全部无效时不执行（不会隐式扩成全轨道），
    /// 返回是否实际改变了选区。
    pub fn select_all_pr(&mut self) -> bool {
        if self.edit.track_selected.is_empty() {
            return false;
        }
        let tracks: Vec<u16> = self.edit.track_selected.iter().copied().collect();
        self.select_all_pr_candidates(tracks)
    }

    /// 明确的「全工程 PR 全选」命令（移动端显式 track < 0 入口使用）：
    /// 枚举全部可编辑音轨，不依赖 `track_selected`。
    pub fn select_all_pr_all_tracks(&mut self) -> bool {
        let tracks: Vec<u16> = (0..self.data.model.tracks.len() as u16).collect();
        self.select_all_pr_candidates(tracks)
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

    /// AR 全选：当前有效范围内可编辑的音符与自动化对象。
    ///
    /// 范围：tick 0 → 全局末尾，keys 0–MAX_KEY；轨道排除 Conductor、Folder、
    /// 折叠文件夹隐藏轨、AR 隐藏轨与锁定轨。无可用轨道时保持原选区不变。
    /// 返回是否实际改变了选区。
    pub fn select_all_ar(&mut self) -> bool {
        let model = &self.data.model;
        let max_end = model.view_tick_length().min(u32::MAX as u64) as u32;
        if max_end == 0 {
            return false;
        }
        let conductor = self.edit.track_cache.conductor_idx;
        let num_tracks = model.tracks.len() as u16;
        let folder_visible = model.folder_visible_mask();

        // 锁定/隐藏轨不参与全选；按连续轨道段生成矩形（Selection 的矩形是
        // track_lo..=track_hi 的连续区间）。
        let usable: Vec<u16> = (0..num_tracks)
            .filter(|&t| {
                let Some(track) = model.tracks.get(t as usize) else {
                    return false;
                };
                Some(t) != conductor
                    && track.kind != yinhe_core::TrackKind::Folder
                    && folder_visible.get(t as usize).copied().unwrap_or(true)
                    && self
                        .edit
                        .track_visible
                        .get(t as usize)
                        .copied()
                        .unwrap_or(true)
                    && !self
                        .edit
                        .track_locked
                        .get(t as usize)
                        .copied()
                        .unwrap_or(false)
            })
            .collect();
        if usable.is_empty() {
            return false;
        }

        self.edit.selected.clear();
        // AR 全选同时纳入可编辑轨道上的 MIRINAE 永久区域（按首锚点 tick 判定）。
        let region_ids: Vec<RegionId> = self
            .data
            .model
            .regions
            .values()
            .filter(|r| {
                usable.contains(&r.track)
                    && r.geometry
                        .start_point()
                        .is_some_and(|(tick, _)| tick >= 0.0 && tick < f64::from(max_end) + 1.0)
            })
            .map(|r| r.id)
            .collect();
        self.edit.selected.set_region_members(region_ids);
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
        // 自动化面板/AR lane 的独立选框不属于本次全选，清除避免残留。
        for panel in self
            .edit
            .controller_panels
            .iter_mut()
            .chain(self.edit.arr_am_views.values_mut())
        {
            if !panel.anchor_sel_rects.is_empty() || panel.anchor_members.is_some() {
                panel.clear_anchor_selection();
                panel.materialized_anchor_rects = 0;
                panel.dirty = true;
            }
        }
        true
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

        // 第一遍：流式扫源范围，音符与区域共享同一时间基准（不物化全量音符；
        // 1.64 亿选区下 collect 会多一份 3GB）。
        let mut src_min_tick = f64::INFINITY;
        let mut src_max_tick = f64::NEG_INFINITY;
        let mut src_min_track = u16::MAX;
        let mut src_count = 0usize;
        clipboard.for_each_note(|note, _| {
            src_min_tick = src_min_tick.min(f64::from(note.start_tick));
            src_max_tick = src_max_tick.max(f64::from(note.end_tick));
            src_min_track = src_min_track.min(note.track);
            src_count += 1;
        });
        let mut region_sources: Vec<&MirinaeRegion> = Vec::new();
        for region in clipboard.regions() {
            let Some((min_t, max_t, _, _)) = region.geometry.rough_bounds() else {
                continue;
            };
            if !min_t.is_finite() || !max_t.is_finite() {
                continue;
            }
            src_min_tick = src_min_tick.min(min_t);
            src_max_tick = src_max_tick.max(max_t);
            src_min_track = src_min_track.min(region.track);
            region_sources.push(region);
        }
        if (src_count == 0 && region_sources.is_empty())
            || !src_min_tick.is_finite()
            || !src_max_tick.is_finite()
        {
            return None;
        }
        let span_f = (src_max_tick - src_min_tick).max(0.0);
        let span = span_f.ceil().min(f64::from(u32::MAX)) as u32;

        let cursor = cursor_tick.max(0.0);
        // AtCursor/Flipped 都以混合内容的共同最早/最晚 tick 为基准，
        // 保证音符与区域粘贴后保持原有相对空间关系。
        let shift = cursor - src_min_tick;
        let mirror_axis = cursor + src_max_tick;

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
        let track_locked = self.edit.track_locked.clone();
        let model_before = self.data.model.clone();
        let selected_before = self.edit.selected.clone();
        let sel_rect_before = self.edit.sel_rect.clone();

        type PastedObjects = (Vec<(yinhe_types::Note, u8)>, Vec<MirinaeRegion>);
        let outcome: Option<PastedObjects> = (|| {
            let model = Arc::make_mut(&mut self.data.model);
            let mut next_note_id = if src_count > 0 {
                let count = u32::try_from(src_count).ok()?;
                model.alloc_note_id_range(count)?
            } else {
                0
            };

            // 第二遍：一次遍历同时构建「按 key 分组的插入批次」与「undo 的 after」，
            // 两者内容同源但不共享（insert_batch 会消耗分组表）。
            let mut new_by_key: std::collections::HashMap<u8, Vec<yinhe_types::Note>> =
                std::collections::HashMap::new();
            let mut after: Vec<(yinhe_types::Note, u8)> = Vec::with_capacity(src_count);
            if src_count > 0 {
                clipboard.for_each_note(|note, key| {
                    if Some(note.track) == conductor {
                        return;
                    }
                    let (new_start, new_end) = match mode {
                        PasteMode::AtOriginal => (note.start_tick, note.end_tick),
                        PasteMode::AtCursor => (
                            (f64::from(note.start_tick) + shift).round().max(0.0) as u32,
                            (f64::from(note.end_tick) + shift).round().max(0.0) as u32,
                        ),
                        PasteMode::Flipped => {
                            // 时间镜像：与区域共用同一镜像轴；音高/力度/gate 不变。
                            let gate = note.end_tick.saturating_sub(note.start_tick);
                            let mirrored = (mirror_axis - f64::from(note.end_tick)).round();
                            let ns = mirrored.max(0.0) as u32;
                            (ns, ns.saturating_add(gate))
                        }
                    };
                    let new_track =
                        (i32::from(note.track) + track_offset).clamp(0, u16::MAX as i32) as u16;
                    // 兜底：任何情况下都不把音符粘贴到 Conductor（Master）轨。
                    if Some(new_track) == conductor
                        || track_locked
                            .get(new_track as usize)
                            .copied()
                            .unwrap_or(false)
                    {
                        return;
                    }
                    // 目标轨必须存在且能承载音符（Folder/Audio/Master 都不能写入）。
                    let Some(target_track) = model.tracks.get(new_track as usize) else {
                        return;
                    };
                    if !target_track.can_hold(yinhe_core::TrackContent::Notes) {
                        return;
                    }
                    // 「允许新重叠音符」关闭：粘贴副本与已有音符重叠 → 跳过该副本。
                    // 检查在批量插入前进行，批次内部互不影响（含剪贴板源音符）。
                    if !allow_overlap
                        && batch_ops::has_overlapping_note(
                            model, new_track, key, new_start, new_end,
                        )
                    {
                        return;
                    }
                    let new_note = yinhe_types::Note {
                        id: next_note_id,
                        start_tick: new_start,
                        end_tick: new_end,
                        velocity: note.velocity,
                        track: new_track,
                    };
                    next_note_id = next_note_id.saturating_add(1);
                    new_by_key.entry(key).or_default().push(new_note);
                    after.push((new_note, key));
                });
            }

            // 区域对象：分配目标文档的新 RegionId，轨道偏移与时间变换与音符共用基准。
            // 目标轨不可承载区域（非 MIDI / 锁定 / 越界）时跳过该区域。
            let mut region_after: Vec<MirinaeRegion> = Vec::with_capacity(region_sources.len());
            for source in &region_sources {
                let new_track =
                    (i32::from(source.track) + track_offset).clamp(0, u16::MAX as i32) as u16;
                if Some(new_track) == conductor
                    || track_locked
                        .get(new_track as usize)
                        .copied()
                        .unwrap_or(false)
                {
                    continue;
                }
                let Some(target_track) = model.tracks.get(new_track as usize) else {
                    continue;
                };
                if target_track.kind != yinhe_core::TrackKind::Midi {
                    continue;
                }
                let new_id = model.alloc_region_id()?;
                let mut copy = (*source).clone();
                copy.id = new_id;
                copy.track = new_track;
                match mode {
                    PasteMode::AtOriginal => {}
                    PasteMode::AtCursor => copy.translate(shift, 0.0),
                    PasteMode::Flipped => copy.mirror_time_axis(mirror_axis),
                }
                region_after.push(copy);
            }
            if new_by_key.is_empty() && region_after.is_empty() {
                return None;
            }

            if !new_by_key.is_empty() {
                batch_ops::insert_batch(model, new_by_key);
            }
            if !region_after.is_empty() {
                for region in &region_after {
                    model.regions.insert(region.id, region.clone());
                }
                model.sync_next_region_id();
                model.bump_region_revision();
            }
            Some((after, region_after))
        })();

        let Some((after, region_after)) = outcome else {
            self.data.model = model_before;
            self.edit.selected = selected_before;
            self.edit.sel_rect = sel_rect_before;
            return None;
        };

        // Update selection to cover pasted objects (notes by new ID, regions by new RegionId).
        self.edit.selected.clear();
        self.edit.sel_rect.clear();
        if !after.is_empty() {
            let max_end = after.iter().map(|(n, _)| n.end_tick).max().unwrap_or(0);
            let min_tick = after.iter().map(|(n, _)| n.start_tick).min().unwrap_or(0);
            let mut track_lo = u16::MAX;
            let mut track_hi = 0u16;
            for (n, _) in &after {
                track_lo = track_lo.min(n.track);
                track_hi = track_hi.max(n.track);
            }
            self.edit.selected.add_rect_track(
                min_tick,
                max_end + 1,
                0,
                MAX_KEY,
                track_lo,
                track_hi,
            );
            // 选区精确跟随粘贴出的副本（新 id），bbox 内的其他音符不纳入。
            self.edit
                .selected
                .set_members(after.iter().map(|(n, _)| n.id));
            self.edit.sel_rect.push_rect(
                (f64::from(min_tick), f64::from(max_end) + 1.0, 0, MAX_KEY),
                false,
            );
        }
        if !region_after.is_empty() {
            self.edit
                .selected
                .set_region_members(region_after.iter().map(|r| r.id));
        }

        let note_action = if after.is_empty() {
            None
        } else {
            Some(UndoAction::Notes(NoteDelta {
                before: vec![],
                after,
            }))
        };
        let region_action = if region_after.is_empty() {
            None
        } else {
            Some(UndoAction::Regions(RegionDelta {
                before: vec![],
                after: region_after,
            }))
        };
        let action = match (note_action, region_action) {
            (Some(a), Some(b)) => UndoAction::Composite(vec![a, b]),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => return None,
        };

        self.data.rebuild_model_dirty();
        if !matches!(action, UndoAction::Notes(_)) {
            self.data.bump_revision();
        }
        Some((action, span))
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
        doc.edit.track_selected = [0u16, 1].into_iter().collect();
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

        assert!(doc.select_all_pr());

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
        doc.edit.track_selected = [0u16, 1, 2].into_iter().collect();
        add(&mut doc, 0, 100, 60);

        assert!(doc.select_all_pr());

        assert_eq!(
            doc.edit.selected.rects.len(),
            1,
            "连续轨道应合并成一个矩形，避免物化时按轨重复扫描 key 桶"
        );
        let (_, _, _, _, tr_lo, tr_hi) = doc.edit.selected.rects[0];
        assert_eq!((tr_lo, tr_hi), (0, 2));
    }

    /// 回归：PR 无选中音轨时不再隐式全选所有轨道；原选区保持不变。
    #[test]
    fn select_all_pr_without_selected_tracks_is_noop() {
        let mut doc = make_doc();
        add(&mut doc, 100, 200, 60);
        doc.edit.selected.add_rect_track(10, 20, 60, 60, 0, 0);
        doc.edit.sel_rect.push_rect((10.0, 20.0, 60, 60), false);
        let selected_before = doc.edit.selected.rects.clone();
        let box_before = doc.edit.sel_rect.rects.clone();

        assert!(!doc.select_all_pr());
        assert_eq!(doc.edit.selected.rects, selected_before);
        assert_eq!(doc.edit.sel_rect.rects, box_before);
    }

    #[test]
    fn select_all_pr_rejects_only_locked_or_hidden_selected_tracks() {
        let mut doc = make_doc();
        add(&mut doc, 100, 200, 60);
        doc.edit.track_selected = [0u16].into_iter().collect();

        doc.edit.track_locked = vec![true];
        assert!(!doc.select_all_pr(), "仅选中锁定音轨时不执行");
        assert!(doc.edit.selected.is_empty());

        doc.edit.track_locked = vec![false];
        doc.edit.track_pianoroll_visible = vec![false];
        assert!(!doc.select_all_pr(), "仅选中 PR 隐藏音轨时不执行");
        assert!(doc.edit.selected.is_empty());
    }

    /// PR 全选只覆盖显式选中的有效音轨，未选中的有效音轨不受影响。
    #[test]
    fn select_all_pr_only_covers_selected_tracks() {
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
        doc.edit.track_selected = [0u16, 2].into_iter().collect();

        assert!(doc.select_all_pr());

        let mut covered: Vec<(u16, u16)> =
            doc.edit.selected.rects.iter().map(|r| (r.4, r.5)).collect();
        covered.sort_unstable();
        assert_eq!(covered, vec![(0, 0), (2, 2)], "未选中的轨道 1 不得被选中");
    }

    /// 显式全工程命令（移动端 track < 0）仍可全选全部有效音轨。
    #[test]
    fn select_all_pr_all_tracks_is_explicit_whole_project_command() {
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
        assert!(doc.edit.track_selected.is_empty());

        assert!(doc.select_all_pr_all_tracks());

        assert_eq!(doc.edit.selected.rects.len(), 1);
        assert_eq!(
            (doc.edit.selected.rects[0].4, doc.edit.selected.rects[0].5),
            (0, 1)
        );
    }

    #[test]
    fn select_all_ar_excludes_hidden_and_locked_and_keeps_state_when_empty() {
        let mut doc = make_doc();
        {
            let model = Arc::make_mut(&mut doc.data.model);
            model.tracks.push(Arc::new(TrackData::new(1, 1)));
            model.tracks.push(Arc::new(TrackData::new(2, 2)));
            model.rebuild();
        }
        doc.edit.track_visible = vec![true, true, false];
        doc.edit.track_pianoroll_visible = vec![true, true, true];
        doc.edit.track_locked = vec![false, true, false];
        add(&mut doc, 0, 100, 60);

        assert!(doc.select_all_ar());
        assert_eq!(
            doc.edit
                .selected
                .rects
                .iter()
                .map(|r| (r.4, r.5))
                .collect::<Vec<_>>(),
            vec![(0, 0)],
            "隐藏轨与锁定轨不参与 AR 全选"
        );
        assert_eq!(
            doc.edit.chan_ar_sel[0].tracks,
            vec![0],
            "通道 AR 选框与有效轨道一致"
        );

        // 没有可编辑轨道时保持原选区不变。
        doc.edit.track_visible = vec![false, false, false];
        let before = doc.edit.selected.rects.clone();
        assert!(!doc.select_all_ar());
        assert_eq!(doc.edit.selected.rects, before);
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
        let pasted = &doc.data.model.notes[60][0];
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
        assert_eq!(dst.data.model.notes[60][0].start_tick, 300);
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
    /// 回归：跨轨粘贴偏移越界或落到不可承载音符的轨时跳过，不写出幽灵轨道。
    #[test]
    fn paste_skips_missing_or_incapable_target_tracks() {
        use yinhe_core::TrackKind;

        fn doc_with_tracks(n: usize) -> Document {
            let mut model = YinModel {
                conductor: Arc::new(ConductorData::default()),
                tracks: (0..n)
                    .map(|i| Arc::new(TrackData::new(i as u8, i as u8)))
                    .collect(),
                ..Default::default()
            };
            model.rebuild();
            let mut doc = Document {
                data: crate::project_data::ProjectData::new(
                    Arc::new(model),
                    Default::default(),
                    Default::default(),
                ),
                edit: crate::edit_state::EditState {
                    track_visible: vec![true; n],
                    track_pianoroll_visible: vec![true; n],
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
            };
            for i in 0..n {
                if i >= 15 {
                    doc.add_note(
                        i as u16,
                        NoteEvent {
                            id: 0,
                            key: 60,
                            start_tick: 100,
                            end_tick: 200,
                            velocity: 100,
                        },
                    );
                }
            }
            doc
        }

        let src = doc_with_tracks(17);
        let mut selection = yinhe_core::Selection::default();
        selection.add_rect_track(100, 201, 60, 60, 15, 16);
        let clipboard = clipboard_with(&src, selection);

        // track_selected={16}，源最早轨 15：偏移 +1，track15→16 有效，track16→17 越界。
        let mut dst = doc_with_tracks(17);
        dst.data.rebuild_model_dirty();
        let before = dst.data.model.note_count;
        let tracks = [16u16].into_iter().collect();
        let (action, _) = dst
            .paste_notes(&clipboard, 400.0, &tracks, PasteMode::AtCursor)
            .expect("至少有效目标轨应粘贴");
        let after = match action {
            UndoAction::Notes(delta) => delta.after,
            other => panic!("expected Notes, got {other:?}"),
        };
        assert_eq!(after.len(), 1, "越界目标轨的音符必须跳过");
        assert_eq!(after[0].0.track, 16);
        assert_eq!(dst.data.model.note_count, before + 1);
        assert!(
            dst.data.model.notes[60]
                .iter()
                .all(|n| (n.track as usize) < dst.data.model.tracks.len()),
            "不得写出不存在的轨道"
        );

        // 目标轨存在但不能承载音符（Folder）时跳过而不是硬写。
        let mut dst2 = doc_with_tracks(17);
        let model = Arc::make_mut(&mut dst2.data.model);
        Arc::make_mut(&mut model.tracks[1]).kind = TrackKind::Folder;
        dst2.data.rebuild_model_dirty();
        let tracks_step = [1u16].into_iter().collect();
        let clip_one = {
            let mut one = yinhe_core::Selection::default();
            one.add_rect_track(100, 201, 60, 60, 15, 15);
            clipboard_with(&src, one)
        };
        // 源轨 15 → 目标 min=1 → 偏移 -14 → 落到 track1（Folder）。
        assert!(
            dst2.paste_notes(&clip_one, 400.0, &tracks_step, PasteMode::AtCursor)
                .is_none(),
            "Folder 轨不可承载音符"
        );
        assert!(dst2.data.model.notes[60].iter().all(|n| n.track != 1));
    }

    #[test]
    fn select_all_pr_includes_regions_on_selected_visible_tracks() {
        let mut doc = make_doc();
        {
            let model = Arc::make_mut(&mut doc.data.model);
            model.tracks.push(Arc::new(TrackData::new(1, 1)));
            model.rebuild();
        }
        doc.edit.track_visible = vec![true, true];
        doc.edit.track_pianoroll_visible = vec![true, true];
        doc.edit.track_locked = vec![false, false];
        doc.edit.track_selected = [0u16].into_iter().collect();
        let (r0, _) = doc
            .create_region(
                0,
                yinhe_types::Region::swept_line((0.0, 60.0), (100.0, 60.0), 60.0),
                Vec::new(),
                100,
            )
            .unwrap();
        let (r1, _) = doc
            .create_region(
                1,
                yinhe_types::Region::swept_line((0.0, 64.0), (100.0, 64.0), 60.0),
                Vec::new(),
                100,
            )
            .unwrap();
        // 区域派生视图使 view_tick_length 足够覆盖，且无普通音符也能全选区域。
        assert!(doc.select_all_pr());
        let ids: Vec<_> = doc.edit.selected.region_members().iter().copied().collect();
        assert_eq!(ids, vec![r0], "只全选选中轨上的区域，隐藏轨以外的 r1 不含");
        assert!(!doc.edit.selected.region_members_contains(r1));

        // 选中含锁定轨时，锁定轨上的区域同样排除。
        doc.edit.track_selected = [0u16, 1].into_iter().collect();
        doc.edit.track_locked = vec![false, true];
        assert!(doc.select_all_pr());
        assert_eq!(
            doc.edit
                .selected
                .region_members()
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![r0]
        );
    }

    fn mixed_source(doc: &mut Document) -> (RegionId, yinhe_core::Selection) {
        add(doc, 100, 200, 60);
        let (rid, _) = doc
            .create_region(
                0,
                yinhe_types::Region::swept_line((0.0, 62.0), (120.0, 62.0), 120.0),
                Vec::new(),
                90,
            )
            .unwrap();
        let mut selection = yinhe_core::Selection::default();
        selection.add_rect_track(100, 201, 60, 60, 0, 0);
        selection.set_region_members([rid]);
        (rid, selection)
    }

    #[test]
    fn mixed_paste_shares_time_base_and_allocates_new_region_id() {
        use crate::clipboard::PasteMode;
        let mut doc = make_doc();
        let (source_region, selection) = mixed_source(&mut doc);
        let clipboard = clipboard_with(&doc, selection);

        let before = doc.capture_snapshot();
        let (action, span) = doc
            .paste_notes(
                &clipboard,
                1000.0,
                &std::collections::HashSet::new(),
                PasteMode::AtCursor,
            )
            .expect("混合粘贴应成功");
        assert_eq!(span, 240, "跨度按音符与区域共同范围计算");
        assert!(matches!(action, UndoAction::Composite(_)));
        let pasted_notes: Vec<_> = doc.data.model.notes[60]
            .iter()
            .filter(|n| n.start_tick >= 1000)
            .collect();
        assert_eq!(pasted_notes.len(), 1);
        assert_eq!(
            (pasted_notes[0].start_tick, pasted_notes[0].end_tick),
            (1100, 1200),
            "音符相对共同起点 0 平移 1000"
        );
        let copy_id = doc
            .edit
            .selected
            .region_members()
            .iter()
            .next()
            .copied()
            .expect("选区跟随新区域");
        assert_ne!(copy_id, source_region, "粘贴必须分配新 RegionId");
        assert!(doc.region(source_region).is_some(), "源区域保留");
        let copy = doc.region(copy_id).unwrap();
        assert_eq!(copy.geometry.start_point().unwrap().0, 1000.0);
        assert_eq!(copy.geometry.rough_bounds().unwrap().1, 1240.0);
        assert_eq!(doc.edit.selected.region_member_count(), 1);
        assert!(doc.edit.selected.members_contains(pasted_notes[0].id));
        assert!(
            !doc.edit.selected.members_contains(1),
            "源音符不留在粘贴选区"
        );

        // 一次撤销同时恢复两类对象。
        doc.push_undo(action, "paste", before);
        assert!(doc.undo());
        assert_eq!(doc.data.model.notes[60].len(), 1);
        assert!(doc.region(copy_id).is_none());
        assert!(doc.region(source_region).is_some());
    }

    #[test]
    fn mixed_paste_flipped_and_at_original_mirror_shared_axis() {
        use crate::clipboard::PasteMode;
        let mut doc = make_doc();
        let (_source_region, selection) = mixed_source(&mut doc);
        let clipboard = clipboard_with(&doc, selection);

        let (_action, span) = doc
            .paste_notes(
                &clipboard,
                500.0,
                &std::collections::HashSet::new(),
                PasteMode::Flipped,
            )
            .expect("翻转粘贴");
        assert_eq!(span, 240);
        let note = doc.data.model.notes[60]
            .iter()
            .find(|n| n.start_tick >= 500)
            .expect("音符镜像副本");
        assert_eq!((note.start_tick, note.end_tick), (540, 640));
        let flipped_id = doc
            .edit
            .selected
            .region_members()
            .iter()
            .next()
            .copied()
            .expect("区域镜像副本");
        let region = doc.region(flipped_id).unwrap();
        let (min_t, max_t, _, _) = region.geometry.rough_bounds().unwrap();
        assert_eq!((min_t, max_t), (500.0, 740.0), "区域与音符共用镜像轴 740");
        assert_eq!(region.geometry.start_point().unwrap().0, 740.0);

        // 原位粘贴保持源坐标，但区域仍获得新 ID。
        let before_count = doc.data.model.regions.len();
        doc.paste_notes(
            &clipboard,
            9999.0,
            &std::collections::HashSet::new(),
            PasteMode::AtOriginal,
        )
        .expect("原位粘贴");
        assert_eq!(doc.data.model.regions.len(), before_count + 1);
        let original_id = doc
            .edit
            .selected
            .region_members()
            .iter()
            .next()
            .copied()
            .unwrap();
        assert_eq!(
            doc.region(original_id)
                .unwrap()
                .geometry
                .start_point()
                .unwrap()
                .0,
            0.0
        );
        assert_eq!(
            doc.data.model.notes[60]
                .iter()
                .filter(|n| n.start_tick == 100 && n.end_tick == 200)
                .count(),
            2
        );
    }

    #[test]
    fn mixed_paste_rolls_back_when_region_id_allocation_fails() {
        use crate::clipboard::PasteMode;
        let mut doc = make_doc();
        let (_source_region, selection) = mixed_source(&mut doc);
        let clipboard = clipboard_with(&doc, selection);
        Arc::make_mut(&mut doc.data.model).next_region_id = u32::MAX;
        doc.edit.selected.clear();
        let next_note_before = doc.data.model.next_note_id;
        assert!(
            doc.paste_notes(
                &clipboard,
                1000.0,
                &std::collections::HashSet::new(),
                PasteMode::AtCursor
            )
            .is_none()
        );
        assert_eq!(
            doc.data.model.notes[60].len(),
            1,
            "区域 ID 分配失败不得留下已粘贴音符"
        );
        assert_eq!(doc.data.model.regions.len(), 1);
        assert!(doc.edit.selected.region_members().is_empty());
        assert_eq!(doc.data.model.next_note_id, next_note_before);
    }

    #[test]
    fn mixed_paste_across_documents_uses_snapshot_and_target_region_ids() {
        use crate::clipboard::PasteMode;
        let mut src = make_doc();
        let (source_region, selection) = mixed_source(&mut src);
        let clipboard = clipboard_with(&src, selection);
        // 复制后编辑/删除源区域，剪贴板仍保留复制时几何。
        src.remove_region(source_region);

        let mut dst = make_doc();
        let (existing, _) = dst
            .create_region(
                0,
                yinhe_types::Region::swept_line((0.0, 72.0), (60.0, 72.0), 60.0),
                Vec::new(),
                100,
            )
            .unwrap();
        dst.paste_notes(
            &clipboard,
            500.0,
            &std::collections::HashSet::new(),
            PasteMode::AtCursor,
        )
        .expect("跨文档混合粘贴");
        assert_eq!(dst.data.model.notes[60].len(), 1);
        assert_eq!(dst.data.model.notes[60][0].start_tick, 600);
        assert_eq!(dst.data.model.regions.len(), 2);
        let copy_id = dst
            .edit
            .selected
            .region_members()
            .iter()
            .next()
            .copied()
            .unwrap();
        assert_ne!(copy_id, existing);
        let copy = dst.region(copy_id).unwrap();
        assert_eq!(copy.geometry.start_point().unwrap().0, 500.0);
        assert_eq!(copy.velocity, 90);
        assert_eq!(copy_id, RegionId(2));
    }
}
