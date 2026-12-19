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

#[cfg(test)]
mod architecture_bench;
#[cfg(test)]
mod retirement_bench;
#[cfg(test)]
mod retirement_synth;
#[cfg(test)]
mod test_util;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use yinhe_types::{KEY_COUNT, NoteSource};
use yinhe_wgpu::{InstanceRenderer, NoteInstance, SUMMARY_LEVEL_COUNT};

use plan::{PlanInput, UploadAction, plan_upload};
pub(crate) use plan::{UploadSyncState, hidden_key_mask};

/// 流式上传每批在 GPU 队列中积压的写入字节上限：超过即提交并等待 GPU，
/// 避免 staging 随整曲上传线性增长。超出只是排队点，不改变上传内容。
const STREAM_FLUSH_BYTES: u64 = 64 * 1024 * 1024;
/// 构建线程向主线程交付结果的有界通道深度。
const STREAM_CHANNEL_DEPTH: usize = 2;

/// 流式加载统计（基准/诊断）：在途已构建临时实例峰值、写入与 flush 次数。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct StreamingLoadStats {
    /// 已构建完成、等待/正在主线程上传的临时实例字节峰值。
    pub temp_peak_bytes: u64,
    /// 全部 key 构建过的临时实例总字节。
    pub temp_built_bytes: u64,
    pub keys_uploaded: u32,
    pub flushes: u32,
    pub flush_bytes: u64,
}

struct BuiltKey {
    key: u8,
    raw: Vec<NoteInstance>,
    summaries: Vec<(usize, Vec<NoteInstance>)>,
    temp_bytes: u64,
}

/// 全量上传：原始音符保留所有轨道（仅过滤 hidden_notes），摘要按当前显隐从源构建。
///
/// 按音高桶流式构建并上传：每次只保留有限个 key 的临时实例（工作线程池 +
/// 有界通道），主线程按 key 上传并释放，队列中积压写入超过上限时提交等待，
/// 不再先构造整曲 `Vec<NoteInstance>` 与原位大数组。
/// 返回 false 表示被取消或中途失败：已清空半成品，调用方不得标记为已上传。
pub(crate) type StreamingStatsOut<'a> = Option<&'a mut StreamingLoadStats>;

#[allow(clippy::too_many_arguments)]
pub(crate) fn upload_all_with_summaries(
    pianoroll: &mut InstanceRenderer,
    midi_src: &dyn NoteSource,
    hidden_notes: &HashSet<(u16, u32, u8)>,
    track_visible: &[bool],
    note_revisions: &[u64; KEY_COUNT],
    lod_enabled: bool,
    cancel: Option<&AtomicBool>,
    stats_out: StreamingStatsOut<'_>,
) -> bool {
    pianoroll.begin_streaming_cull_upload();
    let cancelled = Arc::new(AtomicBool::new(false));
    let temp_live = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let temp_peak = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let temp_built = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let mut stats = StreamingLoadStats::default();
    let (tx, rx) = std::sync::mpsc::sync_channel::<BuiltKey>(STREAM_CHANNEL_DEPTH);
    let mut uploaded_bytes = 0u64;
    let mut pending_bytes = 0u64;
    let mut upload_ok = true;
    let next_key = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let worker_count = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(KEY_COUNT);

    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let tx = tx.clone();
            let next_key = next_key.clone();
            let cancelled_worker = cancelled.clone();
            let temp_live = temp_live.clone();
            let temp_peak = temp_peak.clone();
            let temp_built = temp_built.clone();
            handles.push(scope.spawn(move || {
                loop {
                    if cancelled_worker.load(Ordering::Relaxed)
                        || cancel.is_some_and(|c| c.load(Ordering::Relaxed))
                    {
                        break;
                    }
                    let key = next_key.fetch_add(1, Ordering::Relaxed);
                    if key >= KEY_COUNT {
                        break;
                    }
                    let key = key as u8;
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
                    if cancelled_worker.load(Ordering::Relaxed)
                        || cancel.is_some_and(|c| c.load(Ordering::Relaxed))
                    {
                        break;
                    }
                    let built_bytes = raw.len() as u64 * std::mem::size_of::<NoteInstance>() as u64
                        + summaries
                            .iter()
                            .map(|(_, n)| {
                                n.len() as u64 * std::mem::size_of::<NoteInstance>() as u64
                            })
                            .sum::<u64>();
                    temp_built.fetch_add(built_bytes, Ordering::Relaxed);
                    let live = temp_live.fetch_add(built_bytes, Ordering::Relaxed) + built_bytes;
                    temp_peak.fetch_max(live, Ordering::Relaxed);
                    if tx
                        .send(BuiltKey {
                            key,
                            raw,
                            summaries,
                            temp_bytes: built_bytes,
                        })
                        .is_err()
                    {
                        temp_live.fetch_sub(built_bytes, Ordering::Relaxed);
                        break;
                    }
                }
            }));
        }
        drop(tx);

        while let Ok(built) = rx.recv() {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                cancelled.store(true, Ordering::Relaxed);
                upload_ok = false;
                break;
            }
            let mut bytes = built.raw.len() as u64 * std::mem::size_of::<NoteInstance>() as u64;
            if upload_ok
                && !pianoroll.stream_upload_key_raw(
                    built.key,
                    &built.raw,
                    note_revisions[built.key as usize],
                )
            {
                upload_ok = false;
                cancelled.store(true, Ordering::Relaxed);
            }
            for (level, notes) in &built.summaries {
                bytes += notes.len() as u64 * std::mem::size_of::<NoteInstance>() as u64;
                if upload_ok && !pianoroll.stream_upload_key_summary(*level, built.key, notes) {
                    upload_ok = false;
                    cancelled.store(true, Ordering::Relaxed);
                }
            }
            uploaded_bytes += bytes;
            pending_bytes += bytes;
            stats.keys_uploaded += 1;
            temp_live.fetch_sub(built.temp_bytes, Ordering::Relaxed);
            if pending_bytes >= STREAM_FLUSH_BYTES {
                pianoroll.flush_cull_stream_writes();
                stats.flushes += 1;
                stats.flush_bytes += pending_bytes;
                pending_bytes = 0;
            }
            if !upload_ok {
                cancelled.store(true, Ordering::Relaxed);
                break;
            }
        }
        drop(rx);
        cancelled.store(true, Ordering::Relaxed);
        for handle in handles {
            let _ = handle.join();
        }
    });

    if pending_bytes > 0 || uploaded_bytes > 0 {
        pianoroll.flush_cull_stream_writes();
        stats.flushes += 1;
        stats.flush_bytes += pending_bytes;
    }
    stats.temp_peak_bytes = temp_peak.load(Ordering::Relaxed);
    stats.temp_built_bytes = temp_built.load(Ordering::Relaxed);
    if let Some(out) = stats_out {
        *out = stats;
    }
    if !upload_ok || cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        pianoroll.begin_streaming_cull_upload();
        return false;
    }
    true
}

/// 单 key 增量上传原始音符 + 所有保留档摘要。返回 false 表示需回退全量。
pub(crate) fn upload_key_with_summaries(
    pianoroll: &mut InstanceRenderer,
    midi_src: &dyn NoteSource,
    key: u8,
    hidden_notes: &HashSet<(u16, u32, u8)>,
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
    for (level, &block) in yinhe_wgpu::SUMMARY_BLOCK_TICKS.iter().enumerate() {
        let summary = yinhe_wgpu::build_key_summary_from_source(
            midi_src,
            key,
            block,
            track_visible,
            hidden_notes,
        );
        if !pianoroll.try_incremental_summary_key(level, key, &summary) {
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
    pub hidden_notes: &'a HashSet<(u16, u32, u8)>,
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

/// 同步全量构建 + 上传（所有兜底路径的统一入口）。
fn full_upload(
    pianoroll: &mut InstanceRenderer,
    midi_src: &dyn NoteSource,
    hidden_notes: &HashSet<(u16, u32, u8)>,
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
/// 不先构造整曲摘要数组；队列积压达到阈值同样提交等待以限制 staging。
fn rebuild_lod_summaries_streaming(
    pianoroll: &mut InstanceRenderer,
    midi_src: &dyn NoteSource,
    track_visible: &[bool],
    hidden_notes: &HashSet<(u16, u32, u8)>,
    cancel: Option<&AtomicBool>,
) -> bool {
    if !pianoroll.summary_ready() {
        return false;
    }
    let (tx, rx) = std::sync::mpsc::sync_channel::<(u8, [Vec<NoteInstance>; SUMMARY_LEVEL_COUNT])>(
        STREAM_CHANNEL_DEPTH,
    );
    let next_key = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let worker_count = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(KEY_COUNT);
    let mut ok = true;
    let mut pending_bytes = 0u64;
    let mut uploaded_keys = 0u32;
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let tx = tx.clone();
            let next_key = next_key.clone();
            handles.push(scope.spawn(move || {
                loop {
                    if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                        break;
                    }
                    let key = next_key.fetch_add(1, Ordering::Relaxed);
                    if key >= KEY_COUNT {
                        break;
                    }
                    let key = key as u8;
                    let all = yinhe_wgpu::build_key_summaries_from_source(
                        midi_src,
                        key,
                        track_visible,
                        hidden_notes,
                    );
                    if tx.send((key, all)).is_err() {
                        break;
                    }
                }
            }));
        }
        drop(tx);
        while let Ok((key, all)) = rx.recv() {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                ok = false;
                break;
            }
            let mut key_bytes = 0u64;
            for (level, notes) in all.iter().enumerate() {
                if notes.is_empty() {
                    // 空 key 也要清掉旧摘要段（不能跳过旧数据残留）。
                    if !pianoroll.try_incremental_summary_key(level, key, notes) {
                        ok = false;
                        break;
                    }
                    continue;
                }
                if !pianoroll.try_incremental_summary_key(level, key, notes) {
                    ok = false;
                    break;
                }
                key_bytes += notes.len() as u64 * std::mem::size_of::<NoteInstance>() as u64;
            }
            if !ok {
                break;
            }
            uploaded_keys += 1;
            pending_bytes += key_bytes;
            if pending_bytes >= STREAM_FLUSH_BYTES {
                pianoroll.flush_cull_stream_writes();
                pending_bytes = 0;
            }
        }
        drop(rx);
        for handle in handles {
            let _ = handle.join();
        }
    });
    if pending_bytes > 0 {
        pianoroll.flush_cull_stream_writes();
    }
    let _ = uploaded_keys;
    ok
}

/// 对给定 key 逐个构建 + 增量上传（原始音符 + 摘要）；失败返回 false 需回退全量。
fn upload_dirty_keys(
    pianoroll: &mut InstanceRenderer,
    midi_src: &dyn NoteSource,
    hidden_notes: &HashSet<(u16, u32, u8)>,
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

/// 执行 GPU cull buffer 上传（仅 `use_gpu_cull = true` 时调用）。
///
/// 决策由纯函数 `plan::plan_upload` 给出；这里只负责按计划同步 mask、执行
/// 原始/摘要上传与失败兜底，全部成功后才提交 `UploadSyncState` 版本。
pub fn upload(state: GpuUploadState) {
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
            pending_deltas: pending,
            hidden_mask,
            sync,
        })
    };

    // mask 同步始终先做（即使数据帧跳过）；mask 已写入与数据已完成分开记账。
    if plan.write_track_mask {
        pianoroll.upload_track_mask(track_visible);
        sync.mask_tv_hash = tv_hash;
    }
    pianoroll.upload_track_selected(track_selected);

    if plan.action == UploadAction::Skip {
        return;
    }
    // 只有真正需要上传时才取走并清空增量日志；跳过帧保留到同步完成。
    if let Some(pending) = pending_note_deltas {
        pending.clear();
    }
    let Some(midi_src) = midi else {
        sync.commit(note_key_value, revision, hidden_hash, hidden_mask);
        return;
    };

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
                return;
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
                    return;
                }
                full_done = true;
            }
        }
        UploadAction::Incremental => {
            if !pianoroll.try_incremental_edit_upload(
                midi_src,
                track_visible,
                &plan.edits,
                note_revisions,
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
                    return;
                }
                full_done = true;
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
            return;
        }
    }

    sync.commit(note_key_value, revision, hidden_hash, hidden_mask);
}

#[cfg(test)]
mod tests;
