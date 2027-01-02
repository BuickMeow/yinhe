//! GPU cull 模式下的音符与摘要 buffer 上传逻辑。
//!
//! 原始音符 buffer 按可见轨优先加载：初始只包含当前可见轨，后续首次可见轨
//! 通过 `tracks_key_presence` 增量补建其有音符的 key；已上传过又隐藏的轨道
//! 保留在 buffer 中由 GPU `track_mask` 屏蔽，来回切轨零重传。摘要段依赖可见
//! 轨道的票数/起止/最大力度，不能只靠主导轨 mask，切轨时按当前显隐同步重算。
//! 隐藏音符通过实例级标记局部更新，无法局部处理时回退受影响 key 重建；
//! `revision` 变化按 key revisions 的脏 key 增量上传。

mod edit_delta;
pub(crate) mod plan;
mod stream;
pub(crate) use stream::StreamingLoadStats;

use crate::piano_view::progressive::DirtyKeyRange;

#[cfg(test)]
mod test_util;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use yinhe_types::{HiddenFilter, KEY_COUNT, NoteSource};
use yinhe_wgpu::{InstanceRenderer, NoteInstance, SUMMARY_LEVEL_COUNT};

pub(crate) use plan::{CpuDisplayedFrame, UploadSyncState, hidden_key_mask};
use plan::{PlanInput, UploadAction, mask_union, plan_upload};

/// 全量上传：原始音符保留所有轨道（仅过滤 hidden_notes），摘要按当前显隐从源构建。
///
/// 按音高桶流式构建并上传：每次只保留有限个 key 的临时实例（工作线程池 +
/// 有界通道），主线程按 key 上传并释放，队列中积压写入超过上限时提交等待，
/// 不再先构造整曲 `Vec<NoteInstance>` 与原位大数组。
/// 返回 false 表示被取消或中途失败：已清空半成品，调用方不得标记为已上传。
pub(crate) type StreamingStatsOut<'a> = Option<&'a mut StreamingLoadStats>;

struct BuiltKey {
    key: u8,
    raw: Vec<NoteInstance>,
    summaries: Vec<(usize, Vec<NoteInstance>)>,
}

impl BuiltKey {
    fn bytes(&self) -> u64 {
        (self.raw.len() as u64
            + self
                .summaries
                .iter()
                .map(|(_, notes)| notes.len() as u64)
                .sum::<u64>())
            * std::mem::size_of::<NoteInstance>() as u64
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn upload_all_with_summaries(
    pianoroll: &mut InstanceRenderer,
    midi_src: &dyn NoteSource,
    hidden_notes: &dyn HiddenFilter,
    track_visible: &[bool],
    note_revisions: &[u64; KEY_COUNT],
    lod_enabled: bool,
    cancel: Option<&AtomicBool>,
    stats_out: StreamingStatsOut<'_>,
) -> bool {
    upload_all_with_summaries_masked(
        pianoroll,
        midi_src,
        hidden_notes,
        track_visible,
        track_visible,
        note_revisions,
        lod_enabled,
        cancel,
        stats_out,
    )
}

/// 同 `upload_all_with_summaries`，但原始层只准备 `raw_track_visible` 中的轨道
/// （可见轨优先；隐藏但之前上传过的轨道可保留在 raw 中避免反复重传），
/// 摘要仍按当前 `summary_track_visible` 精确构建。
#[allow(clippy::too_many_arguments)]
pub(crate) fn upload_all_with_summaries_masked(
    pianoroll: &mut InstanceRenderer,
    midi_src: &dyn NoteSource,
    hidden_notes: &dyn HiddenFilter,
    raw_track_visible: &[bool],
    summary_track_visible: &[bool],
    note_revisions: &[u64; KEY_COUNT],
    lod_enabled: bool,
    cancel: Option<&AtomicBool>,
    stats_out: StreamingStatsOut<'_>,
) -> bool {
    // 只扫描包含任一 raw 轨道的 key；空 key 跳过构建。
    let mut key_present = [false; KEY_COUNT];
    let tracks: Vec<u16> = raw_track_visible
        .iter()
        .enumerate()
        .filter_map(|(i, &v)| v.then_some(i as u16))
        .collect();
    if !tracks.is_empty() {
        midi_src.tracks_key_presence(&tracks, &mut key_present);
    }
    pianoroll.begin_streaming_cull_upload();
    let ok = stream::run_key_stream(
        pianoroll,
        cancel,
        |key| {
            let raw = if key_present[key as usize] {
                yinhe_wgpu::build_key_notes_cull(midi_src, key, hidden_notes, raw_track_visible)
            } else {
                Vec::new()
            };
            let summaries: Vec<(usize, Vec<NoteInstance>)> = if lod_enabled {
                yinhe_wgpu::build_key_summaries_from_source(
                    midi_src,
                    key,
                    summary_track_visible,
                    hidden_notes,
                )
                .into_iter()
                .enumerate()
                .collect()
            } else {
                Vec::new()
            };
            BuiltKey {
                key,
                raw,
                summaries,
            }
        },
        BuiltKey::bytes,
        |renderer, _key, built| {
            let mut ok = renderer.stream_upload_key_raw(
                built.key,
                &built.raw,
                note_revisions[built.key as usize],
            );
            if ok {
                for (level, notes) in &built.summaries {
                    if !renderer.stream_upload_key_summary(*level, built.key, notes) {
                        ok = false;
                        break;
                    }
                }
            }
            ok
        },
        InstanceRenderer::flush_cull_stream_writes,
        stats_out,
    );
    if !ok {
        pianoroll.begin_streaming_cull_upload();
    }
    ok
}

/// 单 key 增量上传原始音符 + 所有保留档摘要。返回 false 表示需回退全量。
#[allow(clippy::too_many_arguments)]
pub(crate) fn upload_key_with_summaries(
    pianoroll: &mut InstanceRenderer,
    midi_src: &dyn NoteSource,
    key: u8,
    hidden_notes: &dyn HiddenFilter,
    raw_track_visible: &[bool],
    track_visible: &[bool],
    revision: u64,
    lod_enabled: bool,
) -> bool {
    let raw_notes =
        yinhe_wgpu::build_key_notes_cull(midi_src, key, hidden_notes, raw_track_visible);
    if !pianoroll.try_incremental_key_upload(key, &raw_notes, revision) {
        return false;
    }
    if !lod_enabled {
        return true;
    }
    // 整键五档一次扫描得到全部摘要，避免逐档重复读取原始音符源。
    let summaries =
        yinhe_wgpu::build_key_summaries_from_source(midi_src, key, track_visible, hidden_notes);
    for (level, summary) in summaries.iter().enumerate() {
        if !pianoroll.try_incremental_summary_key(level, key, summary) {
            return false;
        }
    }
    true
}

/// GPU cull 上传所需的状态（含跨帧缓存的 revision/hash）。
pub struct GpuUploadState<'a> {
    pub pianoroll: &'a mut InstanceRenderer,
    pub midi: Option<&'a dyn NoteSource>,
    pub revision: u64,
    pub note_revisions: &'a [u64; KEY_COUNT],
    pub lod_enabled: bool,
    pub track_visible: &'a [bool],
    /// 选中轨道集合：驱动 cull 的「选中置顶」分区（每帧同步，内部去重）。
    pub track_selected: &'a HashSet<u16>,
    pub hidden_notes: &'a dyn HiddenFilter,
    /// 调用方预先算好的 `track_visible` hash（mask 同步与 note_key 共用）。
    pub tv_hash: u64,
    /// 调用方预先算好的 `hidden_notes` hash（增量判定与 note_key 共用）。
    pub hidden_hash: u64,
    /// 跨帧同步状态：已写入 mask 与已完成版本分开记录，只有成功才提交。
    pub sync: &'a mut UploadSyncState,
    /// 可选的取消标志：流式全量上传在 key 间检查，取消后释放半成品。
    pub cancel: Option<&'a AtomicBool>,
    /// 文档累积的待消费音符增量日志（编辑/撤销/重做）：
    /// 上传后取走并清空；为空或无法增量时回退按 key / 全量上传。
    pub pending_note_deltas: Option<&'a mut Vec<yinhe_editor_core::history::NoteDelta>>,
}

/// 一次 GPU 上传的结果摘要：除完成状态外，向渲染调度层报告本轮变化是否
/// 仅为可局部重绘的普通音符增量，以及是否发生全量回退（诊断/性能用）。
#[derive(Clone, Debug)]
pub(crate) struct UploadOutcome {
    /// 本轮决策动作（诊断/Tracy 用）。
    pub action: UploadAction,
    pub tv_changed: bool,
    pub hidden_changed: bool,
    pub region_changed: bool,
    /// `true` 表示本轮数据版本变化仅来自普通音符编辑且增量上传成功，
    /// 且没有显隐/轨道/LOD 等会改变整个画面的变化；此时 `note_edits`
    /// 给出受影响的世界范围，可尝试只重绘这些矩形。
    pub partial_eligible: bool,
    pub note_edits: Vec<DirtyKeyRange>,
    /// 增量日志因失败而回退到全量上传。
    pub incremental_fallback: bool,
}

impl Default for UploadOutcome {
    fn default() -> Self {
        Self {
            action: UploadAction::Skip,
            tv_changed: false,
            hidden_changed: false,
            region_changed: false,
            partial_eligible: false,
            note_edits: Vec::new(),
            incremental_fallback: false,
        }
    }
}

impl UploadOutcome {
    #[cfg_attr(not(feature = "tracy"), allow(dead_code))]
    pub(crate) fn action_code(&self) -> u32 {
        match self.action {
            UploadAction::Skip => 0,
            UploadAction::MarkOnly => 1,
            UploadAction::Full => 2,
            UploadAction::DirtyKeys(_) => 3,
            UploadAction::Incremental => 4,
        }
    }

    fn full_fallback(mut self) -> Self {
        self.partial_eligible = false;
        self.note_edits.clear();
        self.incremental_fallback = true;
        self
    }
}

/// 同步全量构建 + 上传（所有兜底路径的统一入口）。
#[allow(clippy::too_many_arguments)]
fn full_upload(
    pianoroll: &mut InstanceRenderer,
    midi_src: &dyn NoteSource,
    hidden_notes: &dyn HiddenFilter,
    raw_track_visible: &[bool],
    track_visible: &[bool],
    note_revisions: &[u64; KEY_COUNT],
    lod_enabled: bool,
    cancel: Option<&AtomicBool>,
) -> bool {
    upload_all_with_summaries_masked(
        pianoroll,
        midi_src,
        hidden_notes,
        raw_track_visible,
        track_visible,
        note_revisions,
        lod_enabled,
        cancel,
        None,
    )
}

/// 显隐变化后重建全部保留档摘要：按 key 单遍构建五档并流式上传替换，
/// 不重传原始层、不先构造整曲摘要数组；队列积压达到阈值同样提交等待。
fn rebuild_lod_summaries_streaming(
    pianoroll: &mut InstanceRenderer,
    midi_src: &dyn NoteSource,
    track_visible: &[bool],
    hidden_notes: &dyn HiddenFilter,
    cancel: Option<&AtomicBool>,
) -> bool {
    if !pianoroll.summary_ready() {
        return false;
    }
    stream::run_key_stream(
        pianoroll,
        cancel,
        |key| {
            yinhe_wgpu::build_key_summaries_from_source(midi_src, key, track_visible, hidden_notes)
        },
        |levels: &[Vec<NoteInstance>; SUMMARY_LEVEL_COUNT]| {
            levels
                .iter()
                .map(|notes| notes.len() as u64 * std::mem::size_of::<NoteInstance>() as u64)
                .sum()
        },
        |renderer, key, levels| {
            for (level, notes) in levels.iter().enumerate() {
                // 空 key 也要清掉旧摘要段（不能跳过旧数据残留）。
                if !renderer.try_incremental_summary_key(level, key, notes) {
                    return false;
                }
            }
            true
        },
        InstanceRenderer::flush_cull_stream_writes,
        None,
    )
}

/// 对给定 key 逐个构建 + 增量上传（原始音符 + 摘要）；失败返回 false 需回退全量。
#[allow(clippy::too_many_arguments)]
fn upload_dirty_keys(
    pianoroll: &mut InstanceRenderer,
    midi_src: &dyn NoteSource,
    hidden_notes: &dyn HiddenFilter,
    raw_track_visible: &[bool],
    track_visible: &[bool],
    note_revisions: &[u64; KEY_COUNT],
    lod_enabled: bool,
    keys: impl Iterator<Item = u8>,
) -> bool {
    for key in keys {
        if !upload_key_with_summaries(
            pianoroll,
            midi_src,
            key,
            hidden_notes,
            raw_track_visible,
            track_visible,
            note_revisions[key as usize],
            lod_enabled,
        ) {
            return false;
        }
    }
    true
}

/// 从合并后的增量编辑得到受影响 key 的保守 tick 范围（旧+新位置）。
fn dirty_ranges_from_edits(edits: &[yinhe_wgpu::IncrementalKeyEdit]) -> Vec<DirtyKeyRange> {
    let mut out = Vec::new();
    for edit in edits {
        let mut lo = u32::MAX;
        let mut hi = 0u32;
        for (note, _) in edit
            .old_notes
            .iter()
            .map(|n| (*n, edit.key))
            .chain(edit.new_notes.iter().map(|n| (*n, edit.key)))
        {
            lo = lo.min(note.start_tick);
            hi = hi.max(note.end_tick.max(note.start_tick.saturating_add(1)));
        }
        if lo < hi {
            out.push(DirtyKeyRange {
                key: edit.key,
                tick_lo: lo,
                tick_hi: hi,
            });
        }
    }
    out
}

fn dirty_ranges_from_hidden_toggles(
    toggles: &[(u8, yinhe_types::Note, bool)],
) -> Vec<DirtyKeyRange> {
    let mut spans: [Option<(u32, u32)>; KEY_COUNT] = [None; KEY_COUNT];
    for &(key, note, _) in toggles {
        let idx = key as usize;
        if idx >= KEY_COUNT {
            continue;
        }
        let lo = note.start_tick;
        let hi = note.end_tick.max(note.start_tick.saturating_add(1));
        spans[idx] = Some(match spans[idx] {
            Some((old_lo, old_hi)) => (old_lo.min(lo), old_hi.max(hi)),
            None => (lo, hi),
        });
    }
    spans
        .into_iter()
        .enumerate()
        .filter_map(|(key, span)| {
            let (tick_lo, tick_hi) = span?;
            Some(DirtyKeyRange {
                key: key as u8,
                tick_lo,
                tick_hi,
            })
        })
        .collect()
}

/// 摘要层按整 key 行重绘：摘要段代表音符可能跨块移动，不能用单音符 tick 范围裁剪。
fn full_key_dirty_ranges(mask: &[u64; KEY_COUNT / 64]) -> Vec<DirtyKeyRange> {
    (0..KEY_COUNT)
        .filter_map(|key| {
            let bit = mask[key / 64] & (1u64 << (key % 64)) != 0;
            bit.then_some(DirtyKeyRange {
                key: key as u8,
                tick_lo: 0,
                tick_hi: u32::MAX,
            })
        })
        .collect()
}

fn collect_hidden_entries(
    hidden_notes: &dyn HiddenFilter,
) -> Option<Arc<[yinhe_types::HiddenNoteEntry]>> {
    if let Some(slice) = hidden_notes.hidden_entries_slice() {
        return Some(Arc::from(slice));
    }
    let mut entries = Vec::new();
    hidden_notes
        .hidden_entries(&mut entries)
        .then_some(Arc::from(entries))
}

/// 计算隐藏集合的净变化条目：(key, Note, 新隐藏状态)。
/// 任一变化条目缺几何时返回 None，回退整键重建。
/// 按完整几何元组比较而非只按 id：区域生成音符 id 恒为 0，按 id 建表会让
/// 多条区域隐藏条目互相覆盖而漏切隐藏位；普通音符 id 唯一，元组键等价。
fn hidden_toggles_from_diff(
    old: &[yinhe_types::HiddenNoteEntry],
    new: &[yinhe_types::HiddenNoteEntry],
) -> Option<Vec<(u8, yinhe_types::Note, bool)>> {
    use std::collections::HashSet;
    type ToggleKey = (u32, u8, u32, u32, u16, u8);
    let key_of = |e: &yinhe_types::HiddenNoteEntry| -> ToggleKey {
        (e.id, e.key, e.start_tick, e.end_tick, e.track, e.velocity)
    };
    let old_keys: HashSet<ToggleKey> = old.iter().map(key_of).collect();
    let new_keys: HashSet<ToggleKey> = new.iter().map(key_of).collect();
    let note_of = |e: &yinhe_types::HiddenNoteEntry| -> Option<yinhe_types::Note> {
        e.geometry_valid.then_some(yinhe_types::Note {
            id: e.id,
            start_tick: e.start_tick,
            end_tick: e.end_tick,
            velocity: e.velocity,
            track: e.track,
        })
    };
    let mut out = Vec::new();
    for e in new {
        if !old_keys.contains(&key_of(e)) {
            out.push((e.key, note_of(e)?, true));
        }
    }
    for e in old {
        if !new_keys.contains(&key_of(e)) {
            out.push((e.key, note_of(e)?, false));
        }
    }
    Some(out)
}

/// 判断「隐藏集合清空 + 普通音符增量」能否只靠增量日志完成：
/// 新隐藏为空，且所有旧隐藏条目都以旧版本出现在增量 before 里（移动/缩放/
/// 力度等提交帧），增量计划会移除这些旧实例并写入新实例，隐藏位自然清除。
fn hidden_clear_covered_by_edits(
    old: &[yinhe_types::HiddenNoteEntry],
    new: &[yinhe_types::HiddenNoteEntry],
    edits: &[yinhe_wgpu::IncrementalKeyEdit],
) -> bool {
    if !new.is_empty() {
        return false;
    }
    old.iter().all(|entry| {
        edits.iter().any(|edit| {
            edit.key == entry.key
                && edit.old_notes.iter().any(|n| {
                    n.id == entry.id
                        && n.start_tick == entry.start_tick
                        && n.end_tick == entry.end_tick
                        && n.track == entry.track
                        && n.velocity == entry.velocity
                })
        })
    })
}

/// 执行 GPU cull buffer 上传（仅 `use_gpu_cull = true` 时调用）。
///
/// 决策由纯函数 `plan::plan_upload` 给出；这里只负责按计划同步 mask、执行
/// 原始/摘要上传与失败兜底，全部成功后才提交 `UploadSyncState` 版本。
pub fn upload(state: GpuUploadState) -> UploadOutcome {
    let mut outcome = UploadOutcome::default();
    let GpuUploadState {
        pianoroll,
        midi,
        revision,
        note_revisions,
        lod_enabled,
        track_visible,
        track_selected,
        hidden_notes,
        tv_hash,
        hidden_hash,
        sync,
        cancel,
        pending_note_deltas,
    } = state;

    let note_key_value =
        yinhe_wgpu::NoteBufferKey::from_hashes(revision, tv_hash, hidden_hash).value();
    let cull_was_ready = pianoroll.cull_ready();
    if !cull_was_ready {
        sync.done_key = 0;
    }
    let region_revisions = midi.and_then(|src| src.region_revisions());
    let region_changed = region_revisions.is_some_and(|revs| revs != &sync.done_region_revisions);
    // 无变化帧直接跳过：不构造隐藏条目快照/轨道过滤表，也不克隆大型隐藏集合。
    if cull_was_ready && !region_changed && note_key_value == sync.done_key {
        outcome.action = UploadAction::Skip;
        outcome.tv_changed = tv_hash != sync.mask_tv_hash;
        outcome.hidden_changed = hidden_hash != sync.done_hidden_hash;
        outcome.region_changed = region_changed;
        if outcome.tv_changed {
            pianoroll.upload_track_mask(track_visible);
            sync.mask_tv_hash = tv_hash;
        }
        pianoroll.upload_track_selected(track_selected);
        return outcome;
    }
    let hidden_mask = hidden_key_mask(hidden_notes);
    let hidden_changed_now = hidden_hash != sync.done_hidden_hash;
    let new_hidden_entries = if hidden_changed_now || sync.done_hidden_entries.is_none() {
        collect_hidden_entries(hidden_notes)
    } else {
        sync.done_hidden_entries.clone()
    };
    // 可见轨优先：raw 只包含曾经可见过的轨道；当前可见但从未上传的轨道
    // 需要按其有音符的 key 增量重建。隐藏轨道保留在 raw 中（track_mask 屏蔽），
    // 这样来回切轨不反复重传，切轨首帧仍由 GPU mask 保证准确。
    let track_len = track_visible.len().max(sync.uploaded_tracks.len());
    let mut build_tracks = Vec::with_capacity(track_len);
    let mut new_tracks: Vec<u16> = Vec::new();
    for i in 0..track_len {
        let vis = track_visible.get(i).copied().unwrap_or(true);
        let uploaded = sync.uploaded_tracks.get(i).copied().unwrap_or(false);
        if vis && !uploaded {
            new_tracks.push(i as u16);
        }
        build_tracks.push(vis || uploaded);
    }
    // 所有轨道都不可见时仍保留一份已上传 raw（mask 全关），避免 cull 未就绪
    // 导致后续每帧重复全量空上传；正常单轨/多轨切换不受影响。
    if !build_tracks.is_empty() && build_tracks.iter().all(|&v| !v) {
        build_tracks.fill(true);
    }
    let raw_tracks_complete = build_tracks.iter().all(|&v| v);
    // 局部轨道 raw 模式同步给 renderer：上传时记录 CPU shadow，编辑/隐藏
    // 增量可据此直接定位下标，无需扫描模型音高桶。
    pianoroll.set_raw_track_filter((!raw_tracks_complete).then_some(build_tracks.as_slice()));
    let mut new_visible_key_mask = [0u64; KEY_COUNT / 64];
    if cull_was_ready
        && !new_tracks.is_empty()
        && let Some(src) = midi
    {
        let mut keys = [false; KEY_COUNT];
        src.tracks_key_presence(&new_tracks, &mut keys);
        for (key, &present) in keys.iter().enumerate() {
            if present {
                new_visible_key_mask[key / 64] |= 1u64 << (key % 64);
            }
        }
    }
    let plan = {
        let uploaded_revisions = pianoroll.uploaded_key_revisions();
        let pending = pending_note_deltas
            .as_deref()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        plan_upload(&PlanInput {
            cull_was_ready,
            midi_present: midi.is_some(),
            note_key_value,
            tv_hash,
            hidden_hash,
            revision,
            lod_enabled,
            note_revisions,
            uploaded_revisions,
            region_revisions: midi.and_then(|src| src.region_revisions()),
            pending_deltas: pending,
            hidden_mask,
            new_visible_key_mask,
            sync,
        })
    };
    outcome.action = plan.action;
    outcome.tv_changed = plan.tv_changed;
    outcome.hidden_changed = plan.hidden_changed;
    outcome.region_changed = region_changed;

    // mask 同步始终先做（即使数据帧跳过）；mask 已写入与数据已完成分开记账。
    if plan.write_track_mask {
        pianoroll.upload_track_mask(track_visible);
        sync.mask_tv_hash = tv_hash;
    }
    pianoroll.upload_track_selected(track_selected);

    if plan.action == UploadAction::Skip {
        return outcome;
    }
    // 只有真正需要上传时才取走并清空增量日志；跳过帧保留到同步完成。
    if let Some(pending) = pending_note_deltas {
        pending.clear();
    }
    let Some(midi_src) = midi else {
        sync.commit(
            note_key_value,
            revision,
            hidden_hash,
            hidden_mask,
            new_hidden_entries,
            Vec::new(),
        );
        return outcome;
    };
    let region_snapshot = midi_src.region_revisions().copied();

    let mut full_done = false;
    match plan.action {
        UploadAction::Skip => unreachable!("skip returned above"),
        UploadAction::MarkOnly => {}
        UploadAction::Full => {
            if !full_upload(
                pianoroll,
                midi_src,
                hidden_notes,
                &build_tracks,
                track_visible,
                note_revisions,
                lod_enabled,
                cancel,
            ) {
                return outcome;
            }
            full_done = true;
        }
        UploadAction::DirtyKeys(affected) => {
            // 仅隐藏集合变化（关闭 LOD、无音符/区域/轨道变化）：原始层保留
            // 全部实例，只把受影响实例的隐藏位写回原位置，避免整键重建。
            let hidden_toggles = if plan.hidden_changed
                && !plan.tv_changed
                && !plan.revision_changed
                && !region_changed
                && !lod_enabled
                && !pianoroll.summary_ready()
            {
                sync.done_hidden_entries
                    .as_deref()
                    .zip(new_hidden_entries.as_deref())
                    .and_then(|(old, new)| hidden_toggles_from_diff(old, new))
            } else {
                None
            };
            let hidden_ranges = hidden_toggles
                .as_deref()
                .map(dirty_ranges_from_hidden_toggles);
            let hidden_handled = hidden_toggles.is_some_and(|toggles| {
                toggles.is_empty() || pianoroll.try_incremental_hidden_upload(midi_src, &toggles)
            });
            if hidden_handled
                && let Some(ranges) = hidden_ranges.as_deref()
                && !ranges.is_empty()
            {
                outcome.partial_eligible = true;
                outcome.note_edits = ranges.to_vec();
            }
            let keys = (0..KEY_COUNT).filter_map(|i| {
                let bit = affected[i / 64] & (1u64 << (i % 64)) != 0;
                bit.then_some(i as u8)
            });
            let mut dirty_uploaded = false;
            if !hidden_handled {
                if upload_dirty_keys(
                    pianoroll,
                    midi_src,
                    hidden_notes,
                    &build_tracks,
                    track_visible,
                    note_revisions,
                    lod_enabled,
                    keys,
                ) {
                    dirty_uploaded = true;
                } else {
                    if !full_upload(
                        pianoroll,
                        midi_src,
                        hidden_notes,
                        &build_tracks,
                        track_visible,
                        note_revisions,
                        lod_enabled,
                        cancel,
                    ) {
                        return outcome;
                    }
                    full_done = true;
                }
            }
            if dirty_uploaded
                && plan.hidden_changed
                && !plan.tv_changed
                && !plan.revision_changed
                && !region_changed
                && new_hidden_entries.is_some()
                && sync.done_hidden_entries.is_some()
            {
                // LOD 摘要层隐藏变化：受影响 key 的原始层与摘要已整键重建，
                // 前纹理由整 key 行局部重绘更新，避免等后台全层重建出现双影。
                // 仅对可枚举隐藏集合生效；旧式位置集合 key_mask 为全 key，
                // 无法精确限定受影响行，继续走整帧路径。
                let ranges = full_key_dirty_ranges(&affected);
                if !ranges.is_empty() {
                    outcome.partial_eligible = true;
                    outcome.note_edits = ranges;
                }
            }
        }
        UploadAction::Incremental => {
            let note_edits = dirty_ranges_from_edits(&plan.edits);
            // 隐藏集合清空 + 提交编辑同帧到达：所有旧隐藏条目都在增量
            // before 中时，增量计划会移除/替换它们，隐藏位自然清除。
            // LOD 开启时旧摘要曾排除这些隐藏音符；向摘要规划传入旧隐藏 id，
            // 旧态重聚合不再把被隐藏音符当作可见旧态混入。
            let combined_hidden_ok = if plan.hidden_changed && !plan.tv_changed && !region_changed {
                match (
                    sync.done_hidden_entries.as_deref(),
                    new_hidden_entries.as_deref(),
                ) {
                    (Some(old), Some(new)) => hidden_clear_covered_by_edits(old, new, &plan.edits),
                    _ => false,
                }
            } else {
                !plan.hidden_changed
            };
            let only_note_edits = !plan.tv_changed
                && !plan.rebuild_all_summaries
                && !note_edits.is_empty()
                && (!plan.hidden_changed || combined_hidden_ok);
            let incremental_safe = combined_hidden_ok;
            if !incremental_safe {
                // 无法仅靠增量覆盖隐藏变化：整键重建受影响 key（含旧/新隐藏 key）。
                let mut affected = mask_union(&hidden_mask, &sync.done_hidden_keys);
                for edit in &plan.edits {
                    let k = edit.key as usize;
                    affected[k / 64] |= 1u64 << (k % 64);
                }
                let keys = (0..KEY_COUNT).filter_map(|i| {
                    let bit = affected[i / 64] & (1u64 << (i % 64)) != 0;
                    bit.then_some(i as u8)
                });
                if !upload_dirty_keys(
                    pianoroll,
                    midi_src,
                    hidden_notes,
                    &build_tracks,
                    track_visible,
                    note_revisions,
                    lod_enabled,
                    keys,
                ) && !full_upload(
                    pianoroll,
                    midi_src,
                    hidden_notes,
                    &build_tracks,
                    track_visible,
                    note_revisions,
                    lod_enabled,
                    cancel,
                ) {
                    return outcome;
                }
            } else {
                let old_hidden_ids: Option<HashSet<u32>> = if plan.hidden_changed {
                    sync.done_hidden_entries
                        .as_ref()
                        .map(|entries| entries.iter().map(|entry| entry.id).collect())
                } else {
                    None
                };
                if !pianoroll.try_incremental_edit_upload(
                    midi_src,
                    track_visible,
                    &plan.edits,
                    note_revisions,
                    old_hidden_ids.as_ref(),
                ) {
                    outcome = outcome.full_fallback();
                    if !full_upload(
                        pianoroll,
                        midi_src,
                        hidden_notes,
                        &build_tracks,
                        track_visible,
                        note_revisions,
                        lod_enabled,
                        cancel,
                    ) {
                        return outcome;
                    }
                    full_done = true;
                } else if only_note_edits {
                    outcome.partial_eligible = true;
                    outcome.note_edits = note_edits;
                }
            }
        }
    }

    if plan.rebuild_all_summaries && !full_done {
        let rebuilt = rebuild_lod_summaries_streaming(
            pianoroll,
            midi_src,
            track_visible,
            hidden_notes,
            cancel,
        );
        if !rebuilt
            && !full_upload(
                pianoroll,
                midi_src,
                hidden_notes,
                &build_tracks,
                track_visible,
                note_revisions,
                lod_enabled,
                cancel,
            )
        {
            return outcome;
        }
    }

    sync.commit(
        note_key_value,
        revision,
        hidden_hash,
        hidden_mask,
        new_hidden_entries,
        build_tracks,
    );
    if let Some(region_revisions) = region_snapshot {
        sync.done_region_revisions = region_revisions;
    }
    outcome
}

#[cfg(test)]
mod tests;
