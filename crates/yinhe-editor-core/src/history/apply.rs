//! Undo/redo application logic.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use yinhe_core::Selection;
use yinhe_types::{AutomationEvent, MAX_KEY, MirinaeRegion, Note};

use crate::document::{Document, track_color};

use super::UndoAction;

// ---------------------------------------------------------------------------
// UndoAction apply
// ---------------------------------------------------------------------------

impl UndoAction {
    /// Apply the forward action (used by redo).
    pub fn redo(&self, doc: &mut Document) {
        match self {
            UndoAction::Notes(delta) => apply_note_delta(doc, &delta.before, &delta.after),
            // 操作式 undo：按 selection 重放几何变换（不存数据副本）。
            UndoAction::MoveNotes {
                selection,
                delta_ticks,
                delta_keys,
            } => apply_note_shift(doc, selection, *delta_ticks, *delta_keys),
            UndoAction::MoveNotesRows {
                selection,
                delta_ticks,
                layout,
                delta_rows,
            } => apply_note_shift_pitch(
                doc,
                selection,
                *delta_ticks,
                &yinhe_types::PitchShift::Rows {
                    layout: layout.clone(),
                    delta_rows: *delta_rows,
                },
            ),
            UndoAction::ArrangeMoveNotes {
                selection,
                delta_ticks,
                delta_tracks,
            } => apply_arrange_note_shift(doc, selection, *delta_ticks, *delta_tracks),
            UndoAction::ResizeNotes {
                selection,
                side,
                delta_ticks,
            } => apply_note_resize(doc, selection, *side, *delta_ticks),
            UndoAction::FlipNotes {
                selection,
                bounds,
                axis,
            } => apply_note_flip(doc, selection, *bounds, *axis),
            UndoAction::Automation(delta) => apply_automation_delta(
                doc,
                delta.track_idx,
                delta.lane_idx,
                &delta.target,
                &delta.before,
                &delta.after,
            ),
            UndoAction::AutomationLane {
                track_idx,
                lane_idx,
                before: _,
                after,
            } => apply_automation_lane_delta(doc, *track_idx, *lane_idx, after.as_ref()),
            UndoAction::MixerAutomation(delta) => apply_mixer_automation_delta(
                doc,
                delta.node,
                delta.lane_idx,
                &delta.target,
                &delta.before,
                &delta.after,
            ),
            UndoAction::MixerAutomationLane {
                node,
                lane_idx,
                before: _,
                after,
            } => apply_mixer_automation_lane_delta(doc, *node, *lane_idx, after.as_ref()),
            UndoAction::Freeze {
                node,
                before: _,
                after,
            } => {
                if let Some(node) = doc.mixer.node_mut(*node) {
                    node.freeze = after.clone();
                }
                doc.data.bump_revision();
            }
            UndoAction::TrackName {
                track_idx,
                old: _,
                new,
            } => {
                let model = Arc::make_mut(&mut doc.data.model);
                if let Some(track) = model.tracks.get_mut(*track_idx) {
                    let track = Arc::make_mut(track);
                    track.name = new.clone();
                    // 同步显示缓存（AR/PR 轨道列表、info panel 读它）。
                    if let Some(ti) = doc.edit.track_cache.info.get_mut(*track_idx) {
                        ti.name = new.clone();
                    }
                    // SMF 标准：track 0 的 TrackName = song title。
                    // 编辑 track 0 name 时同步到 meta.name，保持一致。
                    if *track_idx == 0 {
                        model.meta.name = new.clone();
                    }
                }
            }
            UndoAction::TrackColor {
                track_idx,
                old: _,
                new,
            } => {
                let model = Arc::make_mut(&mut doc.data.model);
                if let Some(track) = model.tracks.get_mut(*track_idx) {
                    let track = Arc::make_mut(track);
                    track.color = *new;
                    // 显示缓存：显式颜色优先，默认占位色回落调色板
                    // （与 document::track_color 一致，重置颜色后 undo/redo 也正确）。
                    if let Some(c) = doc.edit.track_cache.colors.get_mut(*track_idx) {
                        *c = track_color(track, *track_idx, doc.edit.track_cache.conductor_idx);
                    }
                }
                doc.data.bump_revision();
            }
            UndoAction::TrackInfo {
                track_idx,
                new_name,
                new_port,
                new_channel,
                instrument_channel,
                instrument_after,
                ..
            } => apply_track_info(
                doc,
                *track_idx,
                new_name,
                *new_port,
                *new_channel,
                *instrument_channel,
                *instrument_after,
            ),
            UndoAction::ChannelInstrument {
                channel,
                after,
                drum_after,
                ..
            } => {
                let model = Arc::make_mut(&mut doc.data.model);
                model.ensure_channel_drum_defaults();
                if let Some(slot) = model.channel_instruments.get_mut(*channel as usize) {
                    *slot = *after;
                }
                if let Some(slot) = model.channel_drum_defaults.get_mut(*channel as usize) {
                    *slot = *drum_after;
                }
                doc.data.bump_revision();
            }
            UndoAction::Cover { old: _, new } => {
                doc.data.cover = new.clone();
                doc.data.bump_revision();
            }
            UndoAction::SongInfo { old: _, new } => {
                let model = Arc::make_mut(&mut doc.data.model);
                new.apply_to(&mut model.meta);
            }
            UndoAction::ProjectPpq {
                old: _,
                new,
                rescale,
            } => {
                let model = Arc::make_mut(&mut doc.data.model);
                if *rescale {
                    let from = model.meta.ppq;
                    model.rescale_ppq(*new);
                    doc.data.bump_revision();
                    // 光标/循环区间/选框不在全部在快照里，apply 时先按 PPQ
                    // 比例缩放；选区随后由 undo/redo 的快照（含 ppq）恢复。
                    if from != *new {
                        doc.rescale_edit_ticks(from, *new);
                    }
                } else {
                    model.meta.ppq = *new;
                    model.rebuild_tempo_map();
                }
            }
            UndoAction::ProjectDefaultBpm { old: _, new } => {
                let model = Arc::make_mut(&mut doc.data.model);
                model.meta.default_bpm = *new;
                model.rebuild_tempo_map();
                doc.data.bump_revision();
            }
            UndoAction::CompressionLevel { old: _, new } => {
                let model = Arc::make_mut(&mut doc.data.model);
                model.meta.compression_level = *new;
            }
            UndoAction::EventList(delta) => apply_event_list_delta(doc, delta),
            UndoAction::TrackStructure {
                tracks_before,
                tracks_after,
                note_remap,
                note_remap_inverse: _,
                deleted_notes,
                deleted_regions,
                deleted_sysex,
            } => {
                let model = Arc::make_mut(&mut doc.data.model);
                model.tracks = tracks_after.clone();
                model.apply_track_remap(note_remap);
                // undo remove_track 时 tracks_after 比 tracks_before 长，
                // 此时需要把先前被物理删除的音符插回模型。
                // add_track 的 undo（tracks_after 更短）与 move_track（等长）
                // 都不会进入此分支，deleted_notes 为空时也安全。
                if tracks_after.len() > tracks_before.len() {
                    if !deleted_notes.is_empty() {
                        let mut by_key: HashMap<u8, Vec<Note>> = HashMap::new();
                        for (note, key) in deleted_notes {
                            by_key.entry(*key).or_default().push(*note);
                        }
                        crate::batch_ops::insert_batch(model, by_key);
                    }
                    if !deleted_regions.is_empty() {
                        for region in deleted_regions {
                            model.regions.insert(region.id, region.clone());
                        }
                        model.bump_region_revision();
                    }
                    if !deleted_sysex.is_empty() {
                        model.sysex_events.extend(deleted_sysex.iter().cloned());
                        model.sysex_events.sort_by_key(|e| (e.tick, e.track, e.id));
                        model.ensure_sysex_ids();
                    }
                }
                // 轨道重映射保序（track 非排序键），统计重建无需全量 sort。
                model.rebuild_stats_only();
                doc.data.bump_revision();
                // 按轨道索引的编辑态（可见/锁定/覆盖/AM/editing_track）与
                // 选区必须先按 note_remap 重映射；撤销“删除轨”时新恢复的
                // 轨槽位缺失，用 missing_target_index 找出来插入默认值。
                let insert_idx = if tracks_after.len() > tracks_before.len() {
                    crate::document::track_ops::missing_target_index(note_remap, tracks_after.len())
                } else {
                    None
                };
                doc.remap_edit_for_track_change(note_remap, insert_idx);
                doc.sync_track_caches();
                doc.ensure_rack_track_lcs();
            }
            UndoAction::ImportMidi {
                tracks_before,
                conductor_before,
                note_id_start,
                note_id_end,
                note_keys,
                undone,
            } => {
                // 正向动作（undone=false）在导入流程里已写入，redo 不应再执行。
                // 只有 undo 方向（undone=true）才真正删除导入内容；导入 undo 后
                // `Document::undo` 会清空 redo 栈，所以这条路径不会反向重放。
                if *undone {
                    let model = Arc::make_mut(&mut doc.data.model);
                    crate::midi_import::revert_midi_import(
                        model,
                        tracks_before.clone(),
                        conductor_before.clone(),
                        *note_id_start,
                        *note_id_end,
                        note_keys,
                    );
                    doc.sync_track_caches();
                    doc.data.bump_revision();
                }
            }
            UndoAction::Clips {
                track_idx,
                before: _,
                after,
            } => {
                let model = Arc::make_mut(&mut doc.data.model);
                if let Some(track) = model.tracks.get_mut(*track_idx) {
                    Arc::make_mut(track).clips = after.clone();
                }
                doc.data.bump_revision();
            }
            UndoAction::AudioClips {
                track_idx,
                before: _,
                after,
            } => {
                let model = Arc::make_mut(&mut doc.data.model);
                if let Some(track) = model.tracks.get_mut(*track_idx) {
                    Arc::make_mut(track).audio_clips = after.clone();
                }
                doc.data.bump_revision();
            }
            UndoAction::MixerParams { after, .. } => {
                // 全量替换混音台参数（引擎侧由 UI 层在 undo/redo 后整体推送）。
                doc.mixer = (**after).clone();
                doc.mark_mixer_dirty();
            }
            UndoAction::TrackMute { after, .. } => {
                // 仅替换轨道头静音位覆盖；音频 skip mask 由 UI 层在 undo/redo 后同步。
                doc.edit.track_overrides = after.clone();
            }
            UndoAction::Regions(delta) => {
                apply_region_delta(doc, &delta.before, &delta.after);
            }
            UndoAction::Composite(actions) => {
                for action in actions {
                    action.redo(doc);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Apply helpers
// ---------------------------------------------------------------------------

/// 按 id 应用区域集合 before/after：`before` 中不在 `after` 的 id 删除，
/// `after` 中每个区域插入/覆盖。撤销时 swap before/after 复用同一逻辑。
fn apply_region_delta(doc: &mut Document, before: &[MirinaeRegion], after: &[MirinaeRegion]) {
    if before.is_empty() && after.is_empty() {
        return;
    }
    let model = Arc::make_mut(&mut doc.data.model);
    for old in before {
        if !after.iter().any(|new| new.id == old.id) {
            model.regions.remove(&old.id);
        }
    }
    for new in after {
        model.regions.insert(new.id, new.clone());
    }
    model.sync_next_region_id();
    model.bump_region_revision();
    doc.data.bump_revision();
}

/// Remove `remove` notes and insert `insert` notes into the model.
///
/// Notes in `remove` are matched by their全局唯一 `id`。
fn push_gpu_note_delta(doc: &mut Document, before: Vec<(Note, u8)>, after: Vec<(Note, u8)>) {
    if before.is_empty() && after.is_empty() {
        return;
    }
    doc.data
        .pending_gpu_note_deltas
        .push(crate::history::NoteDelta { before, after });
}

pub(crate) fn apply_note_delta(doc: &mut Document, remove: &[(Note, u8)], insert: &[(Note, u8)]) {
    if remove.is_empty() && insert.is_empty() {
        return;
    }
    let model = Arc::make_mut(&mut doc.data.model);

    // Remove notes by (start_tick, id), grouped by key for a single pass per bucket.
    // 历史 delta 已带原起点：按位置只触碰候选 chunk，并增量维护轨道统计，
    // 不再遍历整桶或让 rebuild_dirty 重扫整个音高桶。
    let mut remove_by_key: HashMap<u8, Vec<(u32, u32)>> = HashMap::new();
    for (note, key) in remove {
        remove_by_key
            .entry(*key)
            .or_default()
            .push((note.start_tick, note.id));
    }
    for (key, targets) in &remove_by_key {
        let k = *key as usize;
        let removed = Arc::make_mut(&mut model.notes[k]).remove_by_positions(targets);
        if !removed.is_empty() {
            model.apply_removed_notes_stats(*key, &removed);
            model.mark_dirty_track_stats_current(*key);
        }
    }

    // Insert `insert` notes, grouped by key (keeps buckets sorted).
    let mut by_key: HashMap<u8, Vec<Note>> = HashMap::new();
    for (note, key) in insert {
        by_key.entry(*key).or_default().push(*note);
    }
    crate::batch_ops::insert_batch(model, by_key);

    model.rebuild_dirty();
    doc.data.bump_revision();
    push_gpu_note_delta(doc, remove.to_vec(), insert.to_vec());
}

/// 操作式 undo：按 selection 收集音符，统一平移 (delta_ticks, delta_keys)。
///
/// redo 方向：selection 为操作前选区，音符在此，施加 +delta。
/// undo 方向：`reversed()` 已把选区平移到操作后位置、delta 取反，
/// 音符在此，施加 −delta——与 redo 共用同一实现。
///
/// 与 `Document::move_selected_notes` 的模型操作一致（收集→变换→删原→插新），
/// 但不碰选区状态。前提：操作不触发 clamp（生成端已检测回退副本制）。
pub(crate) fn apply_note_shift(
    doc: &mut Document,
    selection: &Selection,
    delta_ticks: i64,
    delta_keys: i32,
) {
    apply_note_shift_pitch(
        doc,
        selection,
        delta_ticks,
        &yinhe_types::PitchShift::Semitones(delta_keys),
    );
}

/// 操作式 undo 的统一音高变换版本（半音或按音阶行）。
pub(crate) fn apply_note_shift_pitch(
    doc: &mut Document,
    selection: &Selection,
    delta_ticks: i64,
    pitch: &yinhe_types::PitchShift,
) {
    use yinhe_types::PitchShift;
    if delta_ticks == 0 && pitch.is_zero() {
        return;
    }
    let model = Arc::make_mut(&mut doc.data.model);

    let zero_pitch = pitch.is_zero();

    // 同 key 平移（最常见：拖动/整体 tick 平移）：逐桶原地改 + 失序桶重排。
    // 只深拷贝含选中音符的块，不需要 collect/remove/insert 的全量临时
    //（1.64 亿全选下省 ~6GB 峰值）。跨 key（移调）走下方副本路径。
    //
    // 命中判定必须与 `for_each_selected` 等价：rects 提供 tick/key/track
    // 扫描范围（`accepts_note` 只判属性边界，不含 tick 范围）。
    if zero_pitch {
        let mut gpu_before: Vec<(Note, u8)> = Vec::new();
        let mut gpu_after: Vec<(Note, u8)> = Vec::new();
        let any = crate::batch_ops::update_selected_in_place(model, selection, |n, key| {
            let before = *n;
            let length = n.end_tick - n.start_tick;
            n.start_tick = (n.start_tick as i64 + delta_ticks).max(0) as u32;
            n.end_tick = n.start_tick + length;
            gpu_before.push((before, key));
            gpu_after.push((*n, key));
        });
        if any {
            model.rebuild_dirty();
            doc.data.bump_revision();
            push_gpu_note_delta(doc, gpu_before, gpu_after);
        }
        return;
    }

    let originals = crate::batch_ops::collect_selected(model, selection);
    if originals.is_empty() {
        return;
    }
    let mut new_by_key: HashMap<u8, Vec<Note>> = HashMap::new();
    let mut after: Vec<(Note, u8)> = Vec::with_capacity(originals.len());
    for (note, old_key) in &originals {
        let new_key = match pitch {
            PitchShift::Semitones(d) => ((*old_key as i32) + d).clamp(0, MAX_KEY as i32) as u8,
            _ => pitch.map_key(*old_key),
        };
        let new_start = (note.start_tick as i64 + delta_ticks).max(0) as u32;
        let length = note.end_tick - note.start_tick;
        let moved = Note {
            start_tick: new_start,
            end_tick: new_start + length,
            ..*note
        };
        after.push((moved, new_key));
        new_by_key.entry(new_key).or_default().push(moved);
    }
    crate::batch_ops::remove_selected(model, selection);
    crate::batch_ops::insert_batch(model, new_by_key);
    model.rebuild_dirty();
    doc.data.bump_revision();
    push_gpu_note_delta(doc, originals, after);
}

/// 操作式 undo：按 selection 重放单边拉伸（左改 start、右改 end，统一偏移）。
///
/// 前提：生成端已保证无 clamp、无目标重叠（任一不满足时回退 `Notes` 副本制）。
/// 左拉伸改 start 会破坏桶内序 → 重排；右拉伸只改 end，保持有序。
pub(crate) fn apply_note_resize(
    doc: &mut Document,
    selection: &Selection,
    side: crate::edit_state::ResizeSide,
    delta_ticks: i64,
) {
    if delta_ticks == 0 {
        return;
    }
    let model = Arc::make_mut(&mut doc.data.model);
    let mut gpu_before: Vec<(Note, u8)> = Vec::new();
    let mut gpu_after: Vec<(Note, u8)> = Vec::new();
    let any = crate::batch_ops::update_selected_in_place(model, selection, |n, key| {
        let before = *n;
        match side {
            crate::edit_state::ResizeSide::Left => {
                n.start_tick = (n.start_tick as i64 + delta_ticks).max(0) as u32;
            }
            crate::edit_state::ResizeSide::Right => {
                n.end_tick = (n.end_tick as i64 + delta_ticks).max(0) as u32;
            }
        }
        gpu_before.push((before, key));
        gpu_after.push((*n, key));
    });
    if any {
        model.rebuild_dirty();
        doc.data.bump_revision();
        push_gpu_note_delta(doc, gpu_before, gpu_after);
    }
}

/// 操作式 undo：AR 拖动按 selection 重放 tick + track 平移（逐桶原地改）。
///
/// 前提：生成端已保证无 tick clamp、无轨道夹取/跳过 conductor、无目标重叠
///（任一不满足时生成端回退 `Notes` 副本制）。
pub(crate) fn apply_arrange_note_shift(
    doc: &mut Document,
    selection: &Selection,
    delta_ticks: i64,
    delta_tracks: i32,
) {
    if delta_ticks == 0 && delta_tracks == 0 {
        return;
    }
    let note_capable: Vec<bool> = doc
        .data
        .model
        .tracks
        .iter()
        .map(|t| t.can_hold(yinhe_core::TrackContent::Notes))
        .collect();
    let model = Arc::make_mut(&mut doc.data.model);
    let mut gpu_before: Vec<(Note, u8)> = Vec::new();
    let mut gpu_after: Vec<(Note, u8)> = Vec::new();
    let any = crate::batch_ops::update_selected_in_place(model, selection, |n, key| {
        let before = *n;
        let length = n.end_tick - n.start_tick;
        n.start_tick = (n.start_tick as i64 + delta_ticks).max(0) as u32;
        n.end_tick = n.start_tick + length;
        n.track = yinhe_core::resolve_capable_track(&note_capable, n.track as usize, delta_tracks)
            .map(|t| t as u16)
            .unwrap_or(n.track);
        if *n != before {
            gpu_before.push((before, key));
            gpu_after.push((*n, key));
        }
    });
    if any {
        model.rebuild_dirty();
        doc.data.bump_revision();
        push_gpu_note_delta(doc, gpu_before, gpu_after);
    }
}

/// 操作式 undo：按 selection 收集音符，以 bounds 为镜像边界翻转（两次镜像恒等）。
///
/// 前提：所有音符都在选框内（跨出选框的镜像会触发 clamp，生成端已
/// 检测回退副本制）。
pub(crate) fn apply_note_flip(
    doc: &mut Document,
    selection: &Selection,
    bounds: (u64, u64, u8, u8),
    axis: crate::document::note_edit::FlipAxis,
) {
    let (t0, t1, kl, kh) = bounds;
    let model = Arc::make_mut(&mut doc.data.model);
    let originals = crate::batch_ops::collect_selected(model, selection);
    if originals.is_empty() {
        return;
    }
    let mirror_tick = |v: u32| -> u32 { (t0 as i64 + (t1 as i64 - v as i64)).max(0) as u32 };
    let mut new_by_key: HashMap<u8, Vec<Note>> = HashMap::new();
    let mut after: Vec<(Note, u8)> = Vec::with_capacity(originals.len());
    for (note, old_key) in &originals {
        let (moved, new_key) = match axis {
            crate::document::note_edit::FlipAxis::Horizontal => {
                let new_start = mirror_tick(note.end_tick);
                let new_end = mirror_tick(note.start_tick).max(new_start + 1);
                (
                    Note {
                        start_tick: new_start,
                        end_tick: new_end,
                        ..*note
                    },
                    *old_key,
                )
            }
            crate::document::note_edit::FlipAxis::Vertical => {
                let new_key =
                    (kl as i32 + kh as i32 - *old_key as i32).clamp(0, MAX_KEY as i32) as u8;
                (*note, new_key)
            }
        };
        after.push((moved, new_key));
        new_by_key.entry(new_key).or_default().push(moved);
    }
    crate::batch_ops::remove_selected(model, selection);
    crate::batch_ops::insert_batch(model, new_by_key);
    model.rebuild_dirty();
    doc.data.bump_revision();
    push_gpu_note_delta(doc, originals, after);
}

/// 增量应用自动化事件 delta：删除 `remove`（按 tick 匹配），插入 `insert`
/// （排序后归并，保持 lane 按 tick 有序）。
///
/// redo 传 `(before, after)`；undo 经 `reversed()` 交换后同样调用。
/// 兼容旧的全量快照 entry：全量快照的 before/after 覆盖整个 lane，
/// 增量语义退化为“删全部旧 + 插全部新”= 整体替换。
pub(crate) fn apply_automation_delta(
    doc: &mut Document,
    track_idx: usize,
    _lane_idx: usize,
    target: &yinhe_types::AutomationTarget,
    remove: &[AutomationEvent],
    insert: &[AutomationEvent],
) {
    // 按 target 定位（比 delta 里的 lane_idx 稳：lane 增删后索引可能过期）。
    let model = Arc::make_mut(&mut doc.data.model);
    if let Some((lane, _)) = model.automation_lane_mut(track_idx, target) {
        apply_event_diff(&mut lane.events, remove, insert);
    }
    // Tempo 改了要重建 tempo_map（否则音频引擎和播放光标都用旧 tempo）
    model.commit_automation(target);
    doc.data.bump_revision();
}

/// 应用 automation lane 结构变化（创建/删除整条 lane）。
///
/// after = Some(lane)：在 lane_idx 处插入 lane（越界时 clamp 到末尾），
/// lane.track 校正为 track_idx。after = None：移除 lane_idx 处的 lane
/// （越界时静默忽略，不 panic——规则 17）。
///
/// 不支持 Tempo lane：conductor 的 Tempo 存于 conductor.tempo，不在
/// track.automation_lanes，调用方不会传 Tempo 进来。非 Tempo lane 变化
/// 不影响 tempo_map / 音频，与 apply_automation_delta 的非 Tempo 路径
/// 一致，只需 bump_revision。
fn apply_automation_lane_delta(
    doc: &mut Document,
    track_idx: usize,
    lane_idx: usize,
    after: Option<&yinhe_types::AutomationLane>,
) {
    let model = Arc::make_mut(&mut doc.data.model);
    if let Some(track) = model.tracks.get_mut(track_idx) {
        let track = Arc::make_mut(track);
        match after {
            Some(lane) => {
                let mut lane = lane.clone();
                lane.track = track_idx as u16;
                // 越界防御：clamp 到末尾（调用方保证语义，这里只保证不 panic）。
                let idx = lane_idx.min(track.automation_lanes.len());
                track.automation_lanes.insert(idx, lane);
            }
            None => {
                if lane_idx < track.automation_lanes.len() {
                    track.automation_lanes.remove(lane_idx);
                }
            }
        }
    }
    doc.data.bump_revision();
}

fn apply_mixer_automation_delta(
    doc: &mut Document,
    node: yinhe_types::ChannelId,
    lane_idx: usize,
    target: &yinhe_types::AutomationTarget,
    remove: &[AutomationEvent],
    insert: &[AutomationEvent],
) {
    let Some(node) = doc.mixer.node_mut(node) else {
        return;
    };
    let idx = node
        .automation
        .iter()
        .position(|lane| lane.target == *target)
        .unwrap_or(lane_idx);
    if let Some(lane) = node.automation.get_mut(idx) {
        apply_event_diff(&mut lane.events, remove, insert);
    }
    doc.data.bump_revision();
}

fn apply_mixer_automation_lane_delta(
    doc: &mut Document,
    node: yinhe_types::ChannelId,
    lane_idx: usize,
    after: Option<&yinhe_types::AutomationLane>,
) {
    let Some(node) = doc.mixer.node_mut(node) else {
        return;
    };
    match after {
        Some(lane) => {
            let mut lane = lane.clone();
            lane.track = 0;
            let idx = lane_idx.min(node.automation.len());
            node.automation.insert(idx, lane);
        }
        None => {
            if lane_idx < node.automation.len() {
                node.automation.remove(lane_idx);
            }
        }
    }
    doc.data.bump_revision();
}

/// 对一个按 tick 排序的事件列表做“删 remove + 插 insert”。
/// 删除按 tick 匹配（lane 内 tick 唯一）；插入排序后双路归并（O(N + K)）。
fn apply_event_diff(
    events: &mut Vec<AutomationEvent>,
    remove: &[AutomationEvent],
    insert: &[AutomationEvent],
) {
    if !remove.is_empty() {
        let remove_ticks: HashSet<u32> = remove.iter().map(|e| e.tick).collect();
        events.retain(|e| !remove_ticks.contains(&e.tick));
    }
    if !insert.is_empty() {
        let mut new_events = insert.to_vec();
        new_events.sort_by_key(|e| e.tick);
        let old = std::mem::take(events);
        let mut merged = Vec::with_capacity(old.len() + new_events.len());
        let (mut i, mut j) = (0usize, 0usize);
        while i < old.len() && j < new_events.len() {
            if old[i].tick <= new_events[j].tick {
                merged.push(old[i]);
                i += 1;
            } else {
                merged.push(new_events[j]);
                j += 1;
            }
        }
        merged.extend_from_slice(&old[i..]);
        merged.extend_from_slice(&new_events[j..]);
        *events = merged;
    }
}

/// 把 `EventListDelta::new` 写回到 `target` 指定的事件列表字段。
///
/// 8 种事件列表共用一个 undo 变体后，所有"写到哪"的逻辑集中在这里。
/// 写入后：
/// - TimeSig 需要重建 TempoMap（tempo 依赖 time_sig）。
/// - 其他事件列表只 bump_revision。
fn apply_event_list_delta(doc: &mut Document, delta: &super::EventListDelta) {
    use super::{EventListItem, EventListTarget};
    let model = Arc::make_mut(&mut doc.data.model);
    let needs_tempo_rebuild = matches!(delta.target, EventListTarget::TimeSig);
    match delta.target {
        EventListTarget::TimeSig => {
            let conductor = Arc::make_mut(&mut model.conductor);
            conductor.time_sig = delta
                .new
                .iter()
                .filter_map(|i| match i {
                    EventListItem::TimeSig(e) => Some(e.clone()),
                    _ => None,
                })
                .collect();
        }
        EventListTarget::KeySig => {
            let conductor = Arc::make_mut(&mut model.conductor);
            conductor.key_sig = delta
                .new
                .iter()
                .filter_map(|i| match i {
                    EventListItem::KeySig(e) => Some(e.clone()),
                    _ => None,
                })
                .collect();
        }
        EventListTarget::Marker => {
            let conductor = Arc::make_mut(&mut model.conductor);
            conductor.markers = delta
                .new
                .iter()
                .filter_map(|i| match i {
                    EventListItem::Marker(e) => Some(e.clone()),
                    _ => None,
                })
                .collect();
        }
        EventListTarget::ConductorLyrics => {
            let conductor = Arc::make_mut(&mut model.conductor);
            conductor.lyrics = delta
                .new
                .iter()
                .filter_map(|i| match i {
                    EventListItem::Lyrics(e) => Some(e.clone()),
                    _ => None,
                })
                .collect();
        }
        EventListTarget::ConductorChord => {
            let conductor = Arc::make_mut(&mut model.conductor);
            conductor.chord = delta
                .new
                .iter()
                .filter_map(|i| match i {
                    EventListItem::Chord(e) => Some(e.clone()),
                    _ => None,
                })
                .collect();
        }
        EventListTarget::Lyrics { track } => {
            if let Some(t) = model.tracks.get_mut(track as usize) {
                let t = Arc::make_mut(t);
                t.lyrics = delta
                    .new
                    .iter()
                    .filter_map(|i| match i {
                        EventListItem::Lyrics(e) => Some(e.clone()),
                        _ => None,
                    })
                    .collect();
            }
        }
        EventListTarget::Chord { track } => {
            if let Some(t) = model.tracks.get_mut(track as usize) {
                let t = Arc::make_mut(t);
                t.chord = delta
                    .new
                    .iter()
                    .filter_map(|i| match i {
                        EventListItem::Chord(e) => Some(e.clone()),
                        _ => None,
                    })
                    .collect();
            }
        }
        EventListTarget::ProgramChange { track } => {
            if let Some(t) = model.tracks.get_mut(track as usize) {
                let t = Arc::make_mut(t);
                t.program_change = delta
                    .new
                    .iter()
                    .filter_map(|i| match i {
                        EventListItem::ProgramChange(e) => Some(*e),
                        _ => None,
                    })
                    .collect();
            }
        }
        EventListTarget::SysEx => {
            model.sysex_events = delta
                .new
                .iter()
                .filter_map(|i| match i {
                    EventListItem::Sysex(e) => Some(e.clone()),
                    _ => None,
                })
                .collect();
            model.sysex_events.sort_by_key(|e| (e.tick, e.track, e.id));
            model.ensure_sysex_ids();
        }
    }
    if needs_tempo_rebuild {
        doc.data.rebuild_tempo_map();
    }
    doc.data.bump_revision();
}

/// 应用音轨信息（名称/端口/通道 + 通道默认乐器）；undo/redo 共用。
#[allow(clippy::too_many_arguments)] // 与 UndoAction 字段一一对应
fn apply_track_info(
    doc: &mut Document,
    track_idx: usize,
    name: &str,
    port: u8,
    channel: u8,
    instrument_channel: Option<u8>,
    instrument: Option<yinhe_core::ChannelInstrument>,
) {
    let model = Arc::make_mut(&mut doc.data.model);
    if let Some(t) = model.tracks.get_mut(track_idx) {
        let is_master = t.kind == yinhe_core::TrackKind::Master;
        let t = Arc::make_mut(t);
        t.name = name.to_string();
        if !is_master {
            t.port = port;
            t.channel = channel;
        }
    }
    if let Some(ch) = instrument_channel
        && let Some(slot) = model.channel_instruments.get_mut(ch as usize)
    {
        *slot = instrument;
    }
    if track_idx == 0 {
        model.meta.name = name.to_string();
    }
    if let Some(info) = doc.edit.track_cache.info.get_mut(track_idx) {
        info.name = name.to_string();
        info.port = port;
        info.channel = channel;
    }
    doc.data.bump_revision();
}
