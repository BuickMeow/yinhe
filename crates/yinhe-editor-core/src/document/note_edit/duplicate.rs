//! 复制：原地复制（源保留）与 Alt 拖动复制（选区跟随副本）。
//! Riff 精确任务与拖动共用平铺裁剪/重叠判定/区域生成规则。

use std::sync::Arc;

use yinhe_core::Selection;
use yinhe_types::{MirinaeRegion, Note};

use crate::batch_ops;
use crate::document::{Document, RepeatTile, repeat_tiles_x};
use crate::history::{NoteDelta, RegionDelta, UndoAction};

/// Riff 的纵向轴：PR 复制到不同 key，AR 复制到不同 track。
#[derive(Clone, Copy)]
enum FillAxis {
    Key,
    Track,
}

/// 一次 Riff 的选区范围与延伸距离。
#[derive(Clone, Copy)]
struct RepeatExtent {
    sel_start: i64,
    sel_end: i64,
    extent_x: i64,
    y_start: i64,
    y_end: i64,
    extent_y: i64,
}

/// 精确 Riff 任务的延伸参数（选区周期 + 双轴延伸量）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RepeatExtentParams {
    pub sel_start: i64,
    pub sel_end: i64,
    pub extent_ticks: i64,
    pub key_start: i64,
    pub key_end: i64,
    pub extent_keys: i64,
}

/// Riff 精确统计结果（不物化音符副本）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RiffExtentStats {
    /// 新增普通音符数量。
    pub added_notes: u64,
    /// 新增 MIRINAE 区域数量。
    pub added_regions: u64,
    /// 新增区域的生成量总和（按当前 PPQ 统计）。
    pub added_region_generated: u64,
}

/// 把一个源音符复制到 `(xt, yt)` 对应格子的结果；越界/裁剪为空/重叠跳过时返回 None。
#[allow(clippy::too_many_arguments)]
fn copy_cell_target(
    model: &yinhe_core::YinModel,
    allow_overlap: bool,
    axis: FillAxis,
    num_tracks: usize,
    note: &Note,
    old_key: u8,
    xt: RepeatTile,
    yt: RepeatTile,
    width: i64,
) -> Option<(u8, u16, u32, u32, u8)> {
    let note_y = match axis {
        FillAxis::Key => i64::from(old_key),
        FillAxis::Track => i64::from(note.track),
    };
    if note_y < yt.src_start || note_y >= yt.src_start + yt.len {
        return None;
    }
    let new_y = yt.dst_start + (note_y - yt.src_start);
    let (new_key, new_track) = match axis {
        FillAxis::Key => {
            if !(0..=i64::from(yinhe_types::MAX_KEY)).contains(&new_y) {
                return None;
            }
            (new_y as u8, note.track)
        }
        FillAxis::Track => {
            if new_y < 0 || new_y as usize >= num_tracks {
                return None;
            }
            if model.tracks[new_y as usize].kind != yinhe_core::TrackKind::Midi {
                return None;
            }
            (old_key, new_y as u16)
        }
    };
    let full = xt.len == width;
    let src_lo = if full { i64::MIN } else { xt.src_start };
    let src_hi = if full {
        i64::MAX
    } else {
        xt.src_start + xt.len
    };
    let src_start = i64::from(note.start_tick).max(src_lo);
    let src_end = i64::from(note.end_tick).min(src_hi);
    if src_end <= src_start {
        return None;
    }
    let offset = xt.dst_start - xt.src_start;
    let start = (src_start + offset).max(0);
    let mut end = (src_end + offset).max(0);
    if end <= start {
        return None;
    }
    let max_tick = i64::from(u32::MAX);
    if start > max_tick {
        return None;
    }
    end = end.min(max_tick);
    if end <= start {
        return None;
    }
    let start = start as u32;
    let end = end as u32;
    if !allow_overlap && batch_ops::has_overlapping_note(model, new_track, new_key, start, end) {
        return None;
    }
    Some((new_key, new_track, start, end, note.velocity))
}

/// 生成横向/纵向平铺瓦片（第 0 项始终是原选区，其余为延伸段）。
fn build_repeat_tiles(
    sel_start: i64,
    sel_end: i64,
    extent_x: i64,
    y_start: i64,
    y_end: i64,
    extent_y: i64,
) -> Option<(i64, i64, Vec<RepeatTile>, Vec<RepeatTile>)> {
    let width = sel_end - sel_start;
    let y_span = y_end - y_start;
    if width <= 0 || y_span <= 0 {
        return None;
    }
    let mut x_tiles = Vec::with_capacity(4);
    x_tiles.push(RepeatTile {
        src_start: sel_start,
        dst_start: sel_start,
        len: width,
    });
    x_tiles.extend(repeat_tiles_x(sel_start, sel_end, extent_x));
    let mut y_tiles = Vec::with_capacity(4);
    y_tiles.push(RepeatTile {
        src_start: y_start,
        dst_start: y_start,
        len: y_span,
    });
    y_tiles.extend(repeat_tiles_x(y_start, y_end, extent_y));
    Some((width, y_span, x_tiles, y_tiles))
}

/// 遍历选区音符经瓦片平铺后产生的所有新音符副本（不物化，供提交/统计共用）。
#[allow(clippy::too_many_arguments)]
fn for_each_repeat_note_copy(
    model: &yinhe_core::YinModel,
    selection: &Selection,
    allow_overlap: bool,
    axis: FillAxis,
    num_tracks: usize,
    x_tiles: &[RepeatTile],
    y_tiles: &[RepeatTile],
    width: i64,
    y_start: i64,
    mut visit: impl FnMut(u8, u16, u32, u32, u8),
) {
    let Some((x_origin, x_rest)) = x_tiles.split_first() else {
        return;
    };
    batch_ops::for_each_selected(model, selection, |note, old_key| {
        for &yt in y_tiles.iter() {
            let y_origin = yt.src_start == y_start && yt.dst_start == y_start;
            if y_origin {
                for &xt in x_rest {
                    if let Some((k, tr, s, e, v)) = copy_cell_target(
                        model,
                        allow_overlap,
                        axis,
                        num_tracks,
                        note,
                        old_key,
                        xt,
                        yt,
                        width,
                    ) {
                        visit(k, tr, s, e, v);
                    }
                }
                continue;
            }
            if let Some((k, tr, s, e, v)) = copy_cell_target(
                model,
                allow_overlap,
                axis,
                num_tracks,
                note,
                old_key,
                *x_origin,
                yt,
                width,
            ) {
                visit(k, tr, s, e, v);
            }
            for &xt in x_rest {
                if let Some((k, tr, s, e, v)) = copy_cell_target(
                    model,
                    allow_overlap,
                    axis,
                    num_tracks,
                    note,
                    old_key,
                    xt,
                    yt,
                    width,
                ) {
                    visit(k, tr, s, e, v);
                }
            }
        }
    });
}

/// 遍历选中区域经瓦片平铺产生的所有副本候选（已翻译、未分配新 id；提交/统计共用）。
#[allow(clippy::too_many_arguments)]
fn for_each_repeat_region_candidate(
    model: &yinhe_core::YinModel,
    selection: &Selection,
    track_locked: &[bool],
    axis: FillAxis,
    num_tracks: usize,
    x_tiles: &[RepeatTile],
    y_tiles: &[RepeatTile],
    mut visit: impl FnMut(MirinaeRegion),
) {
    for id in selection.region_members() {
        let Some(source) = model.region(*id) else {
            continue;
        };
        let Some((start_tick, start_key)) = source.geometry.start_point() else {
            continue;
        };
        if !start_tick.is_finite() || !start_key.is_finite() {
            continue;
        }
        let Some((rough_min_t, rough_max_t, rough_min_k, rough_max_k)) =
            source.geometry.rough_bounds()
        else {
            continue;
        };
        for (yi, yt) in y_tiles.iter().enumerate() {
            let in_y_window = match axis {
                FillAxis::Key => {
                    start_key >= yt.src_start as f64 && start_key < (yt.src_start + yt.len) as f64
                }
                FillAxis::Track => {
                    source.track >= yt.src_start as u16
                        && source.track < (yt.src_start + yt.len) as u16
                }
            };
            if !in_y_window {
                continue;
            }
            let dy = yt.dst_start - yt.src_start;
            for (xi, xt) in x_tiles.iter().enumerate() {
                if xi == 0 && yi == 0 {
                    continue;
                }
                if start_tick < xt.src_start as f64 || start_tick >= (xt.src_start + xt.len) as f64
                {
                    continue;
                }
                let dx = xt.dst_start - xt.src_start;
                let mut copy = source.clone();
                copy.id = yinhe_types::RegionId::UNASSIGNED;
                let new_min_t = rough_min_t + dx as f64;
                let new_max_t = rough_max_t + dx as f64;
                if new_min_t < 0.0 || new_max_t > f64::from(u32::MAX) {
                    continue;
                }
                copy.translate(dx as f64, 0.0);
                match axis {
                    FillAxis::Key => {
                        let new_min_k = rough_min_k + dy as f64;
                        let new_max_k = rough_max_k + dy as f64;
                        if new_min_k < 0.0 || new_max_k > f64::from(yinhe_types::MAX_KEY) {
                            continue;
                        }
                        copy.translate(0.0, dy as f64);
                    }
                    FillAxis::Track => {
                        let new_track = source.track as i64 + dy;
                        if new_track < 0 || new_track >= num_tracks as i64 {
                            continue;
                        }
                        let new_track = new_track as usize;
                        if model.tracks[new_track].kind != yinhe_core::TrackKind::Midi
                            || track_locked.get(new_track).copied().unwrap_or(false)
                        {
                            continue;
                        }
                        copy.track = new_track as u16;
                    }
                }
                visit(copy);
            }
        }
    }
}

/// 当前视口窗口内的 Riff 新增音符 ghost（只遍历命中窗口的源音符/瓦片，不物化全部副本）。
///
/// `originals` 必须按 `(key, start_tick, id)` 排序；`max_note_len` 为源音符最大长度，
/// 用于覆盖从窗口左侧延伸进视口的长音符。返回 `(start,end,key,track,velocity)`。
#[allow(clippy::too_many_arguments)]
pub fn riff_ghost_notes_in_window(
    model: &yinhe_core::YinModel,
    allow_overlap: bool,
    originals: &[(Note, u8)],
    max_note_len: u32,
    params: RepeatExtentParams,
    key_lo: u8,
    key_hi: u8,
    tick_lo: u32,
    tick_hi: u32,
) -> Vec<(u32, u32, u8, u16, u8)> {
    let mut out = Vec::new();
    if tick_lo >= tick_hi || key_lo > key_hi || originals.is_empty() {
        return out;
    }
    let Some((width, _y_span, x_tiles, y_tiles)) = build_repeat_tiles(
        params.sel_start,
        params.sel_end,
        params.extent_ticks,
        params.key_start,
        params.key_end,
        params.extent_keys,
    ) else {
        return out;
    };
    let num_tracks = model.tracks.len();
    let max_len = i128::from(max_note_len);
    for (yi, &yt) in y_tiles.iter().enumerate() {
        let dy = yt.dst_start - yt.src_start;
        let src_key_lo = (i64::from(key_lo) - dy).max(yt.src_start).max(0);
        let src_key_hi = (i64::from(key_hi) - dy)
            .min(yt.src_start + yt.len - 1)
            .min(i64::from(yinhe_types::MAX_KEY));
        if src_key_lo > src_key_hi {
            continue;
        }
        for (xi, &xt) in x_tiles.iter().enumerate() {
            if xi == 0 && yi == 0 {
                continue;
            }
            let dx = xt.dst_start - xt.src_start;
            let full = xt.len == width;
            let tile_src_hi = if full {
                i64::MAX
            } else {
                xt.src_start + xt.len
            };
            let target_lo = i128::from(tick_lo) - i128::from(dx);
            let target_hi = i128::from(tick_hi) - i128::from(dx);
            let scan_lo = target_lo - max_len;
            let mut scan_hi = target_hi;
            if !full {
                scan_hi = scan_hi.min(i128::from(tile_src_hi));
            }
            if scan_hi <= 0 || scan_lo >= i128::from(u32::MAX) {
                continue;
            }
            for sk in src_key_lo..=src_key_hi {
                let sk_u8 = sk as u8;
                let key_start_idx = originals.partition_point(|(_, k)| *k < sk_u8);
                let key_end_idx = originals.partition_point(|(_, k)| *k <= sk_u8);
                if key_start_idx >= key_end_idx {
                    continue;
                }
                let slice = &originals[key_start_idx..key_end_idx];
                let lo_idx = slice.partition_point(|(n, _)| i128::from(n.start_tick) < scan_lo);
                let hi_idx = slice.partition_point(|(n, _)| i128::from(n.start_tick) < scan_hi);
                if lo_idx >= hi_idx {
                    continue;
                }
                for (note, old_key) in &slice[lo_idx..hi_idx] {
                    if let Some((new_key, new_track, start, end, velocity)) = copy_cell_target(
                        model,
                        allow_overlap,
                        FillAxis::Key,
                        num_tracks,
                        note,
                        *old_key,
                        xt,
                        yt,
                        width,
                    ) && start < tick_hi
                        && end > tick_lo
                        && new_key >= key_lo
                        && new_key <= key_hi
                    {
                        out.push((start, end, new_key, new_track, velocity));
                    }
                }
            }
        }
    }
    out
}

impl Document {
    /// Duplicate all selected notes. Returns an `UndoAction` if any notes were duplicated.
    pub fn duplicate_selected(&mut self) -> Option<UndoAction> {
        self.duplicate_impl(0, &yinhe_types::PitchShift::Semitones(0), true)
    }

    /// Duplicate selected notes and offset the copies by `(delta_ticks, delta_keys)`.
    ///
    /// 原音符保留不动，副本平移到目标位置；选区同步移到副本范围，便于连续操作。
    /// 用于 Alt+拖动复制：一步操作，一个 undo entry。
    pub fn duplicate_selected_to(
        &mut self,
        delta_ticks: i64,
        delta_keys: i32,
    ) -> Option<UndoAction> {
        self.duplicate_selected_to_pitch(
            delta_ticks,
            &yinhe_types::PitchShift::Semitones(delta_keys),
        )
    }

    /// Alt 拖动复制：按统一音高变换复制（半音或音阶行），选区跟随副本。
    pub fn duplicate_selected_to_pitch(
        &mut self,
        delta_ticks: i64,
        pitch: &yinhe_types::PitchShift,
    ) -> Option<UndoAction> {
        self.duplicate_impl(delta_ticks, pitch, false)
    }

    /// PR Riff：横向按 `extent_ticks`、纵向按 `extent_keys` 延伸到选区外。
    ///
    /// `extent_ticks` / `extent_keys` 是拖拽距离（可为负），不是完整选区步数。
    /// 最后一段按剩余距离裁剪：选区 1 小节、横向延伸到 5/4 小节时，生成
    /// 1 小节完整副本 + 开头 1/4 小节的部分副本。纵向同理：选两轨向下
    /// 延伸一轨时，只复制第一轨（选区的一半）到第三轨。
    pub fn repeat_selected_keys_extent(
        &mut self,
        sel_start: i64,
        sel_end: i64,
        extent_ticks: i64,
        key_start: i64,
        key_end: i64,
        extent_keys: i64,
    ) -> Option<UndoAction> {
        let allow_overlap = self.edit.allow_overlapping_notes;
        self.repeat_selected_extent_impl(
            RepeatExtent {
                sel_start,
                sel_end,
                extent_x: extent_ticks,
                y_start: key_start,
                y_end: key_end,
                extent_y: extent_keys,
            },
            FillAxis::Key,
            allow_overlap,
        )
    }

    /// 精确 Riff 任务入口：以锁定的 allow_overlap 语义在当前选区上提交（选区由调用方锁定）。
    pub fn repeat_selected_keys_extent_with_overlap(
        &mut self,
        params: RepeatExtentParams,
        allow_overlap: bool,
    ) -> Option<UndoAction> {
        self.repeat_selected_extent_impl(
            RepeatExtent {
                sel_start: params.sel_start,
                sel_end: params.sel_end,
                extent_x: params.extent_ticks,
                y_start: params.key_start,
                y_end: params.key_end,
                extent_y: params.extent_keys,
            },
            FillAxis::Key,
            allow_overlap,
        )
    }

    /// AR Riff：横向按 `extent_ticks`、纵向按 `extent_rows` 延伸到选区外。
    pub fn repeat_selected_tracks_extent(
        &mut self,
        sel_start: i64,
        sel_end: i64,
        extent_ticks: i64,
        row_start: i64,
        row_end: i64,
        extent_rows: i64,
    ) -> Option<UndoAction> {
        let allow_overlap = self.edit.allow_overlapping_notes;
        self.repeat_selected_extent_impl(
            RepeatExtent {
                sel_start,
                sel_end,
                extent_x: extent_ticks,
                y_start: row_start,
                y_end: row_end,
                extent_y: extent_rows,
            },
            FillAxis::Track,
            allow_overlap,
        )
    }

    /// 精确统计 Riff 新增普通音符/区域/区域生成量：与提交共用瓦片裁剪/重叠/越界/区域规则，
    /// 不物化任何音符副本。
    pub fn repeat_keys_extent_stats(
        &self,
        selection: &Selection,
        params: RepeatExtentParams,
        allow_overlap: bool,
    ) -> RiffExtentStats {
        let mut stats = RiffExtentStats::default();
        if !selection.has_any_object() || (params.extent_ticks == 0 && params.extent_keys == 0) {
            return stats;
        }
        let Some((width, _y_span, x_tiles, y_tiles)) = build_repeat_tiles(
            params.sel_start,
            params.sel_end,
            params.extent_ticks,
            params.key_start,
            params.key_end,
            params.extent_keys,
        ) else {
            return stats;
        };
        let model = &self.data.model;
        let num_tracks = model.tracks.len();
        for_each_repeat_note_copy(
            model,
            selection,
            allow_overlap,
            FillAxis::Key,
            num_tracks,
            &x_tiles,
            &y_tiles,
            width,
            params.key_start,
            |_, _, _, _, _| {
                stats.added_notes = stats.added_notes.saturating_add(1);
            },
        );
        let ppq = model.meta.ppq;
        for_each_repeat_region_candidate(
            model,
            selection,
            &self.edit.track_locked,
            FillAxis::Key,
            num_tracks,
            &x_tiles,
            &y_tiles,
            |copy| {
                stats.added_regions = stats.added_regions.saturating_add(1);
                let (generated, _, _) = copy.generated_stats(ppq);
                stats.added_region_generated =
                    stats.added_region_generated.saturating_add(generated);
            },
        );
        stats
    }

    fn repeat_selected_extent_impl(
        &mut self,
        extent: RepeatExtent,
        axis: FillAxis,
        allow_overlap: bool,
    ) -> Option<UndoAction> {
        let RepeatExtent {
            sel_start,
            sel_end,
            extent_x,
            y_start,
            y_end,
            extent_y,
        } = extent;
        if !self.edit.selected.has_any_object() || (extent_x == 0 && extent_y == 0) {
            return None;
        }
        let (width, _y_span, x_tiles, y_tiles) =
            build_repeat_tiles(sel_start, sel_end, extent_x, y_start, y_end, extent_y)?;
        let num_tracks = self.data.model.tracks.len();

        // 区域对象按同一组瓦片平移；每个瓦片副本分配独立 RegionId。
        // 部分尾段只复制起点落在该源窗口内的区域，保持与音符 Riff 相近的裁剪边界。
        let region_candidates: Vec<MirinaeRegion> = {
            let model = &self.data.model;
            let mut candidates = Vec::new();
            for_each_repeat_region_candidate(
                model,
                &self.edit.selected,
                &self.edit.track_locked,
                axis,
                num_tracks,
                &x_tiles,
                &y_tiles,
                |copy| candidates.push(copy),
            );
            candidates
        };

        let model_before = self.data.model.clone();
        type RepeatResult = (Vec<(Note, u8)>, Vec<MirinaeRegion>);
        let outcome = (|| -> Option<RepeatResult> {
            let after_notes: Vec<(Note, u8)> = {
                let model = &self.data.model;
                let mut new_by_key: std::collections::HashMap<u8, Vec<Note>> =
                    std::collections::HashMap::new();
                for_each_repeat_note_copy(
                    model,
                    &self.edit.selected,
                    allow_overlap,
                    axis,
                    num_tracks,
                    &x_tiles,
                    &y_tiles,
                    width,
                    y_start,
                    |new_key, new_track, start_tick, end_tick, velocity| {
                        new_by_key.entry(new_key).or_default().push(Note {
                            id: 0,
                            start_tick,
                            end_tick,
                            velocity,
                            track: new_track,
                        });
                    },
                );
                if new_by_key.is_empty() && region_candidates.is_empty() {
                    return None;
                }
                if new_by_key.is_empty() {
                    Vec::new()
                } else {
                    let model = Arc::make_mut(&mut self.data.model);
                    let mut after = Vec::new();
                    for (key, notes) in new_by_key.iter_mut() {
                        for n in notes.iter_mut() {
                            n.id = model.alloc_note_id()?;
                            after.push((*n, *key));
                        }
                    }
                    batch_ops::insert_batch(model, new_by_key);
                    after
                }
            };
            let model = Arc::make_mut(&mut self.data.model);
            let mut region_after = Vec::with_capacity(region_candidates.len());
            for mut copy in region_candidates {
                copy.id = model.alloc_region_id()?;
                region_after.push(copy);
            }
            if !region_after.is_empty() {
                for region in &region_after {
                    model.regions.insert(region.id, region.clone());
                }
                model.sync_next_region_id();
                model.bump_region_revision();
            }
            Some((after_notes, region_after))
        })();

        let Some((after, region_after)) = outcome else {
            self.data.model = model_before;
            return None;
        };
        self.data.rebuild_model_dirty();
        self.data.bump_revision();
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
        match (note_action, region_action) {
            (Some(a), Some(b)) => Some(UndoAction::Composite(vec![a, b])),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    /// 复制的公共实现（`duplicate_selected` / `duplicate_selected_to`）。
    ///
    /// 流式两遍（不物化 `collect_selected`）：`auto_span` 时先求选区跨度作偏移，
    /// 再逐音符构建副本批次。1.64 亿全选下省去一份 ~3GB 中间 `Vec`。
    /// 「允许新重叠音符」关闭时，与操作前已有音符重叠的副本逐个跳过；
    /// 全部被跳过则不动选区、不产生 undo。
    fn duplicate_impl(
        &mut self,
        delta_ticks: i64,
        pitch: &yinhe_types::PitchShift,
        auto_span: bool,
    ) -> Option<UndoAction> {
        if self.edit.selected.is_empty() {
            return None;
        }
        let allow_overlap = self.edit.allow_overlapping_notes;
        let after = {
            let model = &self.data.model;

            // 自动偏移（duplicate_selected）：取选区跨度（流式，不物化）。
            let (delta_ticks, pitch) = if auto_span {
                let mut min_start = u32::MAX;
                let mut max_end = 0u32;
                batch_ops::for_each_selected(model, &self.edit.selected, |n, _| {
                    min_start = min_start.min(n.start_tick);
                    max_end = max_end.max(n.end_tick);
                });
                if min_start == u32::MAX {
                    return None;
                }
                let time_shift = ((max_end - min_start).max(1)) as i64;
                (time_shift, yinhe_types::PitchShift::Semitones(0).clone())
            } else {
                (delta_ticks, pitch.clone())
            };

            let mut new_by_key: std::collections::HashMap<u8, Vec<yinhe_types::Note>> =
                std::collections::HashMap::new();
            batch_ops::for_each_selected(model, &self.edit.selected, |note, old_key| {
                let new_key = pitch.map_key(old_key);
                let length = note.end_tick.saturating_sub(note.start_tick);
                let new_start =
                    super::translate_note_tick(note.start_tick, delta_ticks).min(u32::MAX - length);
                let new_end = new_start + length;
                // 「允许新重叠音符」关闭：副本与操作前已有音符重叠 → 跳过该副本。
                // 检查在批量插入前进行，批次内部互不影响（含各副本的原音符）。
                if !allow_overlap
                    && batch_ops::has_overlapping_note(
                        model, note.track, new_key, new_start, new_end,
                    )
                {
                    return;
                }
                // id 延后到插入前统一发号（流式阶段借用 &model，无法 alloc）。
                new_by_key
                    .entry(new_key)
                    .or_default()
                    .push(yinhe_types::Note {
                        id: 0,
                        start_tick: new_start,
                        end_tick: new_end,
                        velocity: note.velocity,
                        track: note.track,
                    });
            });

            // 全部被跳过：不动选区、不产生 undo。
            if new_by_key.is_empty() {
                return None;
            }

            let model = Arc::make_mut(&mut self.data.model);
            let mut after: Vec<(yinhe_types::Note, u8)> = Vec::new();
            for (key, notes) in new_by_key.iter_mut() {
                for n in notes.iter_mut() {
                    n.id = model.alloc_note_id()?;
                    after.push((*n, *key));
                }
            }
            batch_ops::insert_batch(model, new_by_key);

            // 选区跟随副本（新 id 精确跟随，落点处的其他音符不纳入）。
            if auto_span {
                self.edit.offset_sel_ticks(delta_ticks);
            } else {
                self.edit.selected.offset_pitch(delta_ticks, &pitch);
            }
            let mut copy_ids = yinhe_types::NoteBitsetBuilder::new();
            for (n, _) in &after {
                copy_ids.insert(n.id);
            }
            self.edit.selected.set_members_bitset(copy_ids.build());
            after
        };
        self.data.rebuild_model_dirty();
        // 复制会改变音符数据但 per-key revision 的变化不足以让 GPU 层缓存
        // 失效（gpu_upload 先查 data.revision），必须同步 bump 文档 revision。
        self.data.bump_revision();
        Some(UndoAction::Notes(NoteDelta {
            before: vec![],
            after,
        }))
    }
}
