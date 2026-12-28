//! GPU cull 模式下的音符与摘要 buffer 上传逻辑。
//!
//! 原始音符 buffer 不再按 `track_visible` 过滤：轨道显隐由 GPU `track_mask`
//! 实时过滤，因此切轨不需要重传/重建原始音符，任意多轨隐藏与恢复都能首帧
//! 精确生效。摘要段依赖可见轨道的票数/起止/最大力度，不能只靠主导轨 mask；
//! 切轨时从音符源按完整块与当前显隐同步重算全部保留档位并替换，首帧即正确。
//! `hidden_notes` 影响原始成员与摘要统计，按受影响 key 增量重建；
//! `revision` 变化按 key revisions 的脏 key 增量上传。

mod edit_delta;
pub(crate) mod plan;
mod stream;
pub(crate) use stream::StreamingLoadStats;

use crate::piano_view::progressive::DirtyKeyRange;

#[cfg(test)]
mod architecture_bench;
#[cfg(test)]
mod retirement_bench;
#[cfg(test)]
mod retirement_synth;
#[cfg(test)]
mod test_util;

use std::collections::HashSet;
use std::sync::atomic::AtomicBool;

use yinhe_types::{HiddenFilter, KEY_COUNT, NoteSource};
use yinhe_wgpu::{InstanceRenderer, NoteInstance, SUMMARY_LEVEL_COUNT};

use plan::{PlanInput, UploadAction, plan_upload};
pub(crate) use plan::{UploadSyncState, hidden_key_mask};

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
    pianoroll.begin_streaming_cull_upload();
    let ok = stream::run_key_stream(
        pianoroll,
        cancel,
        |key| {
            let raw = yinhe_wgpu::build_key_notes(midi_src, key, hidden_notes, &[]);
            let summaries: Vec<(usize, Vec<NoteInstance>)> = if lod_enabled {
                yinhe_wgpu::build_key_summaries_from_source(
                    midi_src,
                    key,
                    track_visible,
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
pub(crate) fn upload_key_with_summaries(
    pianoroll: &mut InstanceRenderer,
    midi_src: &dyn NoteSource,
    key: u8,
    hidden_notes: &dyn HiddenFilter,
    track_visible: &[bool],
    revision: u64,
    lod_enabled: bool,
) -> bool {
    let raw_notes = yinhe_wgpu::build_key_notes(midi_src, key, hidden_notes, &[]);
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
fn full_upload(
    pianoroll: &mut InstanceRenderer,
    midi_src: &dyn NoteSource,
    hidden_notes: &dyn HiddenFilter,
    track_visible: &[bool],
    note_revisions: &[u64; KEY_COUNT],
    lod_enabled: bool,
    cancel: Option<&AtomicBool>,
) -> bool {
    upload_all_with_summaries(
        pianoroll,
        midi_src,
        hidden_notes,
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
fn upload_dirty_keys(
    pianoroll: &mut InstanceRenderer,
    midi_src: &dyn NoteSource,
    hidden_notes: &dyn HiddenFilter,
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
    let hidden_mask = hidden_key_mask(hidden_notes);
    let region_changed = midi.is_some_and(|src| {
        let revs = src.region_revisions();
        revs.is_some_and(|revs| revs != &sync.done_region_revisions)
    });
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
        sync.commit(note_key_value, revision, hidden_hash, hidden_mask);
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
            let keys = (0..KEY_COUNT).filter_map(|i| {
                let bit = affected[i / 64] & (1u64 << (i % 64)) != 0;
                bit.then_some(i as u8)
            });
            if !upload_dirty_keys(
                pianoroll,
                midi_src,
                hidden_notes,
                track_visible,
                note_revisions,
                lod_enabled,
                keys,
            ) {
                if !full_upload(
                    pianoroll,
                    midi_src,
                    hidden_notes,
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
        UploadAction::Incremental => {
            let note_edits = dirty_ranges_from_edits(&plan.edits);
            let only_note_edits = !plan.tv_changed
                && !plan.hidden_changed
                && !plan.rebuild_all_summaries
                && !note_edits.is_empty();
            if !pianoroll.try_incremental_edit_upload(
                midi_src,
                track_visible,
                &plan.edits,
                note_revisions,
            ) {
                outcome = outcome.full_fallback();
                if !full_upload(
                    pianoroll,
                    midi_src,
                    hidden_notes,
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
                track_visible,
                note_revisions,
                lod_enabled,
                cancel,
            )
        {
            return outcome;
        }
    }

    sync.commit(note_key_value, revision, hidden_hash, hidden_mask);
    if let Some(region_revisions) = region_snapshot {
        sync.done_region_revisions = region_revisions;
    }
    outcome
}

#[cfg(test)]
mod tests;
