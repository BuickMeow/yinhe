//! GPU cull 模式下的音符与摘要 buffer 上传逻辑。
//!
//! 原始音符 buffer 不再按 `track_visible` 过滤：轨道显隐由 GPU `track_mask`
//! 实时过滤，因此切轨不需要重传/重建原始音符，任意多轨隐藏与恢复都能首帧
//! 精确生效。摘要段依赖可见轨道的票数/起止/最大力度，不能只靠主导轨 mask；
//! 切轨时从音符源按完整块与当前显隐同步重算全部保留档位并替换，首帧即正确。
//! `hidden_notes` 影响原始成员与摘要统计，按受影响 key 增量重建；
//! `revision` 变化按 key revisions 的脏 key 增量上传。

mod edit_delta;

#[cfg(test)]
mod architecture_bench;
#[cfg(test)]
mod retirement_bench;
#[cfg(test)]
mod retirement_synth;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use yinhe_types::{KEY_COUNT, MAX_KEY, NoteSource};
use yinhe_wgpu::{InstanceRenderer, NoteInstance, SUMMARY_LEVEL_COUNT};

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
    /// 跨帧缓存：上次完整上传的 note_key.value()。变化时触发上传。
    pub last_cull_revision: &'a mut u64,
    /// 跨帧缓存：上次 revision（用于增量检测）。
    pub last_cull_revision_only: &'a mut u64,
    /// 跨帧缓存：上次 hidden_notes hash（用于增量检测）。
    pub last_hidden_hash: &'a mut u64,
    /// 跨帧缓存：上次 track_visible hash（track_mask 变化检测）。
    pub last_tv_hash: &'a mut u64,
    /// 跨帧缓存：上次上传时 hidden_notes 的 key 位图（hidden 增量重建的
    /// 受影响 key 判定：当前 ∪ 上次 = 需重建的 key 并集）。
    pub last_hidden_keys: &'a mut HiddenKeyMask,
    /// 可选的取消标志：流式全量上传在 key 间检查，取消后释放半成品。
    pub cancel: Option<&'a AtomicBool>,
    /// 文档累积的待消费音符增量日志（编辑/撤销/重做）：
    /// 上传后取走并清空；为空或无法增量时回退按 key / 全量上传。
    pub pending_note_deltas: Option<&'a mut Vec<yinhe_editor_core::history::NoteDelta>>,
}

/// 本帧是否可跳过上传（纯函数）。cull 未 ready 时即使 note_key 命中初始
/// 值也绝不早退：`hash_bools([true]) == 1` 时单轨首帧
/// `note_key = revision(1) ^ 1 ^ 0 = 0`，0 == 0 碰撞会把「强制失效」
/// 抵消掉，导致首帧跳过全量上传而空屏。
fn can_skip_upload(cull_was_ready: bool, note_key_value: u64, last_cull_revision: u64) -> bool {
    cull_was_ready && note_key_value == last_cull_revision
}

/// Track 显隐 mask 同步：任何变化立即上传（8KB 写入，让 cull shader
/// 立即按当前轨道集合过滤原始层与摘要层）。
fn sync_track_mask(
    pianoroll: &mut InstanceRenderer,
    track_visible: &[bool],
    tv_hash: u64,
    last_tv_hash: &mut u64,
) {
    if tv_hash != *last_tv_hash {
        pianoroll.upload_track_mask(track_visible);
        *last_tv_hash = tv_hash;
    }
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

/// 跨帧上传追踪：统一收尾时写入的缓存字段。
struct UploadTracking<'a> {
    last_cull_revision: &'a mut u64,
    last_cull_revision_only: &'a mut u64,
    last_hidden_hash: &'a mut u64,
    last_hidden_keys: &'a mut HiddenKeyMask,
}

impl UploadTracking<'_> {
    /// 记录「当前 revision/hidden 已完整上传到 GPU」。
    fn mark_uploaded(
        &mut self,
        note_key_value: u64,
        revision: u64,
        hidden_hash: u64,
        hidden_notes: &HashSet<(u16, u32, u8)>,
    ) {
        *self.last_cull_revision = note_key_value;
        *self.last_cull_revision_only = revision;
        *self.last_hidden_hash = hidden_hash;
        *self.last_hidden_keys = hidden_key_mask(hidden_notes);
    }
}

/// 执行 GPU cull buffer 上传（仅 `use_gpu_cull = true` 时调用）。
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
        last_cull_revision,
        last_cull_revision_only,
        last_hidden_hash,
        last_tv_hash,
        last_hidden_keys,
        cancel,
        pending_note_deltas,
    } = state;

    let note_key_value =
        yinhe_wgpu::NoteBufferKey::from_hashes(revision, tv_hash, hidden_hash).value();
    let cull_was_ready = pianoroll.cull_ready();
    if !cull_was_ready {
        *last_cull_revision = 0;
    }
    let tv_changed = tv_hash != *last_tv_hash;
    let hidden_changed = hidden_hash != *last_hidden_hash;
    let revision_changed = revision != *last_cull_revision_only;

    // 1. Track 显隐 mask 与选中轨道 mask 同步：任何变化立即上传。
    sync_track_mask(pianoroll, track_visible, tv_hash, last_tv_hash);
    pianoroll.upload_track_selected(track_selected);

    if can_skip_upload(cull_was_ready, note_key_value, *last_cull_revision) {
        return;
    }
    // 只在确认需要上传时取走并清空增量日志（跳过帧保留到真正同步）。
    let pending_deltas = pending_note_deltas.map(std::mem::take).unwrap_or_default();

    let mut tracking = UploadTracking {
        last_cull_revision,
        last_cull_revision_only,
        last_hidden_hash,
        last_hidden_keys,
    };

    let Some(midi_src) = midi else {
        tracking.mark_uploaded(note_key_value, revision, hidden_hash, hidden_notes);
        return;
    };

    let mut full_needed = !cull_was_ready;
    if !full_needed && (hidden_changed || revision_changed) {
        let mut dirty_rev = [false; KEY_COUNT];
        if revision_changed {
            let uploaded = pianoroll.uploaded_key_revisions();
            for key in 0u8..=MAX_KEY {
                if note_revisions[key as usize] != uploaded[key as usize] {
                    dirty_rev[key as usize] = true;
                }
            }
        }
        // 纯音符编辑增量快速路径：原始层分段替换 + 全部保留档摘要段级更新。
        // 摘要增量要求 track_visible 未变；显隐变化时摘要整表按新显隐重算。
        let try_note_incremental =
            !hidden_changed && !(tv_changed && lod_enabled) && revision_changed;
        let mut done = false;
        let mut inc_failed = false;
        if try_note_incremental {
            let coalesced = edit_delta::coalesce(&pending_deltas);
            let dirty_any = dirty_rev.iter().any(|&d| d);
            let touched_any = coalesced.touched.iter().any(|&t| t);
            let uncovered = dirty_rev
                .iter()
                .zip(coalesced.touched.iter())
                .any(|(&d, &t)| d && !t);
            if !uncovered && !coalesced.edits.is_empty() && (dirty_any || touched_any) {
                if pianoroll.try_incremental_edit_upload(
                    midi_src,
                    track_visible,
                    &coalesced.edits,
                    note_revisions,
                ) {
                    done = true;
                } else {
                    inc_failed = true;
                }
            }
        }
        if inc_failed {
            // 增量半途失败可能已替换部分 key：走全量清理重建保证一致。
            full_needed = true;
        } else if !done && (hidden_changed || dirty_rev.iter().any(|&d| d)) {
            // 受影响 key = hidden 变化并集 ∪ revision 脏 key（整 key 重建）。
            let mut affect = [0u64; KEY_COUNT / 64];
            if hidden_changed {
                let union = mask_union(&hidden_key_mask(hidden_notes), tracking.last_hidden_keys);
                for (dst, bits) in affect.iter_mut().zip(union) {
                    *dst |= bits;
                }
            }
            for (key, &dirty) in dirty_rev.iter().enumerate() {
                if dirty {
                    affect[key / 64] |= 1u64 << (key % 64);
                }
            }
            let keys = (0..KEY_COUNT).filter_map(|i| {
                let bit = affect[i / 64] & (1u64 << (i % 64)) != 0;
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
                full_needed = true;
            }
        }
    }
    if full_needed {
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
    } else if tv_changed && lod_enabled {
        // 原始层已含所有轨（mask 即时过滤），只需按当前显隐重算/替换全部摘要。
        debug_assert!(!hidden_changed || !full_needed);
        if !rebuild_lod_summaries_streaming(
            pianoroll,
            midi_src,
            track_visible,
            hidden_notes,
            cancel,
        ) && !full_upload(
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
    }

    tracking.mark_uploaded(note_key_value, revision, hidden_hash, hidden_notes);
}

pub(crate) type HiddenKeyMask = [u64; KEY_COUNT / 64];

/// 用于 hidden 增量重建的受影响 key 判定。
fn hidden_key_mask(hidden_notes: &std::collections::HashSet<(u16, u32, u8)>) -> HiddenKeyMask {
    let mut mask = [0u64; KEY_COUNT / 64];
    for &(_, _, key) in hidden_notes {
        let k = key as usize;
        mask[k / 64] |= 1u64 << (k % 64);
    }
    mask
}

/// 位图按位或（a ∪ b）。
fn mask_union(a: &HiddenKeyMask, b: &HiddenKeyMask) -> HiddenKeyMask {
    core::array::from_fn(|i| a[i] | b[i])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::Arc;
    use yinhe_core::NoteEvent;
    use yinhe_editor_core::Document;
    use yinhe_editor_core::history::NoteDelta;
    use yinhe_test_helpers::{MockMidi, make_midi, make_stress_model};
    use yinhe_types::{Note, NoteBucket};

    fn headless_components() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        let desc = wgpu::DeviceDescriptor {
            required_features: adapter.features() & wgpu::Features::INDIRECT_FIRST_INSTANCE,
            ..Default::default()
        };
        pollster::block_on(adapter.request_device(&desc)).ok()
    }

    fn make_target(device: &wgpu::Device, pw: u32, ph: u32) -> (wgpu::Texture, wgpu::TextureView) {
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("upload_test_target"),
            size: wgpu::Extent3d {
                width: pw,
                height: ph,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        (target, view)
    }

    fn read_rgba(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        pw: u32,
        ph: u32,
    ) -> Vec<u8> {
        let bytes_per_row = pw * 4;
        let aligned_row = bytes_per_row.div_ceil(256) * 256;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("upload_test_readback"),
            size: (aligned_row * ph) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(aligned_row),
                    rows_per_image: Some(ph),
                },
            },
            wgpu::Extent3d {
                width: pw,
                height: ph,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([enc.finish()]);
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done2 = done.clone();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| {
            done2.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        assert!(done.load(std::sync::atomic::Ordering::SeqCst));
        let mapped = buffer.slice(..).get_mapped_range().expect("map");
        let mut out = Vec::with_capacity((pw * ph * 4) as usize);
        for row in 0..ph {
            let start = row as usize * aligned_row as usize;
            out.extend_from_slice(&mapped[start..start + bytes_per_row as usize]);
        }
        drop(mapped);
        buffer.unmap();
        out
    }

    fn render_uniforms_and_colors(
        pw: u32,
        ph: u32,
        track_colors: &[[f32; 4]],
    ) -> (yinhe_wgpu::PianorollRenderJob, yinhe_types::PianoRollView) {
        let view_data = yinhe_types::PianoRollView {
            key_height: 20.0,
            viewport_h: ph as f32,
            main_size: 0.0,
            orientation: yinhe_types::Orientation::Horizontal,
            scope_ticks: None,
            scope_viewport_w: 0.0,
            base: yinhe_types::TimelineViewBase {
                pixels_per_tick: 0.1,
                scroll_x: 0.0,
                scroll_y: 2000.0,
                left_panel_width: 60.0,
                dirty: true,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            layout: yinhe_types::PitchLayout::default(),
            square_lock_ticks: None,
        };
        let job = yinhe_wgpu::build_render_job(
            pw,
            ph,
            &view_data,
            &yinhe_core::Selection::default(),
            track_colors,
            0.0,
            false,
            0,
        );
        (job, view_data)
    }

    fn setup_renderer(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        job: &yinhe_wgpu::PianorollRenderJob,
    ) -> InstanceRenderer {
        let mut renderer = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        renderer.upload_track_colors(&job.track_colors);
        renderer.upload_selection(&job.selection);
        renderer.upload_uniforms(job.uniforms);
        renderer
    }

    #[allow(clippy::too_many_arguments)]
    fn upload_state_with(
        renderer: &mut InstanceRenderer,
        midi: &dyn NoteSource,
        tv: &[bool],
        hidden: &HashSet<(u16, u32, u8)>,
        revisions: &[u64; KEY_COUNT],
        cache: &mut UploadCache,
        revision: u64,
        pending: Option<&mut Vec<yinhe_editor_core::history::NoteDelta>>,
    ) {
        upload(GpuUploadState {
            pianoroll: renderer,
            midi: Some(midi),
            revision,
            note_revisions: revisions,
            lod_enabled: true,
            track_visible: tv,
            track_selected: &HashSet::new(),
            hidden_notes: hidden,
            tv_hash: yinhe_wgpu::hash_bools(tv),
            hidden_hash: yinhe_wgpu::hash_hidden(hidden),
            last_cull_revision: &mut cache.last_cull_revision,
            last_cull_revision_only: &mut cache.last_cull_revision_only,
            last_hidden_hash: &mut cache.last_hidden_hash,
            last_tv_hash: &mut cache.last_tv_hash,
            last_hidden_keys: &mut cache.last_hidden_keys,
            cancel: None,
            pending_note_deltas: pending,
        });
    }

    fn upload_state(
        renderer: &mut InstanceRenderer,
        midi: &dyn NoteSource,
        tv: &[bool],
        hidden: &HashSet<(u16, u32, u8)>,
        revisions: &[u64; KEY_COUNT],
        cache: &mut UploadCache,
    ) {
        upload_state_with(renderer, midi, tv, hidden, revisions, cache, 1, None);
    }

    struct UploadCache {
        last_cull_revision: u64,
        last_cull_revision_only: u64,
        last_hidden_hash: u64,
        last_tv_hash: u64,
        last_hidden_keys: HiddenKeyMask,
    }
    impl Default for UploadCache {
        fn default() -> Self {
            Self {
                last_cull_revision: 0,
                last_cull_revision_only: 0,
                last_hidden_hash: 0,
                last_tv_hash: 0,
                last_hidden_keys: [0; KEY_COUNT / 64],
            }
        }
    }

    fn draw_to(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut InstanceRenderer,
        view: &wgpu::TextureView,
        pw: u32,
        ph: u32,
    ) {
        let mut enc = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc, view, pw, ph);
        queue.submit([enc.finish()]);
    }

    /// 决策表：仅选中轨变化 + 修订/视口无变化时，帧被跳过但选中 mask 仍上传，
    /// 且尚未消费的增量日志不得被丢弃；仅全局修订变化无脏 key 时不写 GPU。
    #[test]
    fn skip_frame_updates_selected_mask_and_preserves_pending_log() {
        let Some((device, queue)) = headless_components() else {
            return;
        };
        let pw = 640u32;
        let ph = 400u32;
        let colors = [[0.2, 0.7, 1.0, 1.0], [1.0, 0.3, 0.2, 1.0]];
        let (job, _) = render_job_view(pw, ph, 0.1, 0.0, &colors);
        let model = make_midi(vec![(5, 0, 100, 0, 90), (5, 50, 150, 1, 80)]);
        let tv = vec![true, true];
        let hidden: HashSet<(u16, u32, u8)> = HashSet::new();
        let revisions = [0u64; KEY_COUNT];
        let mut renderer = setup_renderer(&device, &queue, &job);
        let mut cache = UploadCache::default();
        upload_state_with(
            &mut renderer,
            &model,
            &tv,
            &hidden,
            &revisions,
            &mut cache,
            1,
            None,
        );
        assert!(renderer.cull_ready());

        // 同 revision/tv/hidden → note_key 命中跳过；但 selected mask 更新仍要执行。
        let selected: HashSet<u16> = [0u16].into_iter().collect();
        let mut pending = vec![yinhe_editor_core::history::NoteDelta {
            before: vec![],
            after: vec![(
                yinhe_types::Note {
                    id: 999,
                    start_tick: 10,
                    end_tick: 20,
                    velocity: 80,
                    track: 0,
                },
                5,
            )],
        }];
        let before = renderer.gpu_upload_stats();
        upload(GpuUploadState {
            pianoroll: &mut renderer,
            midi: Some(&model),
            revision: 1,
            note_revisions: &revisions,
            lod_enabled: true,
            track_visible: &tv,
            track_selected: &selected,
            hidden_notes: &hidden,
            tv_hash: yinhe_wgpu::hash_bools(&tv),
            hidden_hash: yinhe_wgpu::hash_hidden(&hidden),
            last_cull_revision: &mut cache.last_cull_revision,
            last_cull_revision_only: &mut cache.last_cull_revision_only,
            last_hidden_hash: &mut cache.last_hidden_hash,
            last_tv_hash: &mut cache.last_tv_hash,
            last_hidden_keys: &mut cache.last_hidden_keys,
            cancel: None,
            pending_note_deltas: Some(&mut pending),
        });
        let after = renderer.gpu_upload_stats();
        assert!(
            after.mask_calls > before.mask_calls,
            "选中轨变化必须上传 mask"
        );
        assert_eq!(after.note_bytes, before.note_bytes, "跳过帧不重传音符");
        assert_eq!(
            after.summary_bytes, before.summary_bytes,
            "跳过帧不重传摘要"
        );
        assert_eq!(pending.len(), 1, "跳过帧不得消费尚未同步的增量日志");

        // 仅全局 revision 递增（无脏 key、无日志）：不写 note/summary，但记录已同步。
        let before = renderer.gpu_upload_stats();
        upload_state_with(
            &mut renderer,
            &model,
            &tv,
            &hidden,
            &revisions,
            &mut cache,
            2,
            None,
        );
        let after = renderer.gpu_upload_stats();
        assert_eq!(after.note_bytes, before.note_bytes);
        assert_eq!(after.summary_bytes, before.summary_bytes);
        assert_eq!(after.copy_calls, before.copy_calls);
        assert!(cache.last_cull_revision_only == 2);
    }

    /// 决策表：隐藏恢复必须覆盖旧隐藏 key 的并集，包括 key 255（末位掩码字）。
    #[test]
    fn hidden_restore_union_covers_key_255() {
        let Some((device, queue)) = headless_components() else {
            return;
        };
        let pw = 800u32;
        let ph = 600u32;
        let colors = [[0.2, 0.7, 1.0, 1.0]];
        let layout = yinhe_types::PitchLayout::for_key_count(256);
        let view = yinhe_types::PianoRollView {
            key_height: 4.0,
            viewport_h: ph as f32,
            main_size: pw as f32,
            orientation: yinhe_types::Orientation::Horizontal,
            scope_ticks: None,
            scope_viewport_w: 0.0,
            base: yinhe_types::TimelineViewBase {
                pixels_per_tick: 0.5,
                scroll_x: 0.0,
                scroll_y: 0.0,
                left_panel_width: 0.0,
                dirty: true,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            layout,
            square_lock_ticks: None,
        };
        let job = yinhe_wgpu::build_render_job(
            pw,
            ph,
            &view,
            &yinhe_core::Selection::default(),
            &colors,
            0.0,
            false,
            0,
        );
        let model = make_midi(vec![(255, 0, 100, 0, 100), (5, 0, 100, 0, 100)]);
        let tv = vec![true];
        let empty: HashSet<(u16, u32, u8)> = HashSet::new();
        let hidden: HashSet<(u16, u32, u8)> = [(0, 0, 255)].into_iter().collect();
        let revisions = [0u64; KEY_COUNT];

        let (hidden_target, hidden_view) = make_target(&device, pw, ph);
        let (restored_target, restored_view) = make_target(&device, pw, ph);
        let (ref_target, ref_view) = make_target(&device, pw, ph);
        let mut renderer = setup_renderer(&device, &queue, &job);
        let mut cache = UploadCache::default();
        upload_state(&mut renderer, &model, &tv, &hidden, &revisions, &mut cache);
        draw_to(&device, &queue, &mut renderer, &hidden_view, pw, ph);
        let hidden_img = read_rgba(&device, &queue, &hidden_target, pw, ph);

        upload_state(&mut renderer, &model, &tv, &empty, &revisions, &mut cache);
        draw_to(&device, &queue, &mut renderer, &restored_view, pw, ph);
        let restored_img = read_rgba(&device, &queue, &restored_target, pw, ph);
        assert_ne!(hidden_img, restored_img, "恢复 key 255 后画面应变化");

        let mut reference = setup_renderer(&device, &queue, &job);
        let mut ref_cache = UploadCache::default();
        upload_state(
            &mut reference,
            &model,
            &tv,
            &empty,
            &revisions,
            &mut ref_cache,
        );
        draw_to(&device, &queue, &mut reference, &ref_view, pw, ph);
        let ref_img = read_rgba(&device, &queue, &ref_target, pw, ph);
        assert_eq!(restored_img, ref_img, "恢复后应与全新无隐藏上传逐像素一致");
        let non_black = restored_img
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] > 8 || p[1] > 8 || p[2] > 8)
            .count();
        assert!(non_black > 0, "256 键布局下 key 255 应在画面内");
    }

    /// 决策表：同帧编辑 + 轨道显隐 + 隐藏集合同时变化时，原始层与摘要层都基于
    /// 同一新版本；不得先写部分旧摘要，结果必须与干净全量上传逐像素一致。
    #[test]
    fn simultaneous_edit_visibility_and_hidden_matches_fresh_upload() {
        let Some((device, queue)) = headless_components() else {
            return;
        };
        let pw = 800u32;
        let ph = 600u32;
        let colors = [[0.2, 0.7, 1.0, 1.0], [1.0, 0.3, 0.2, 1.0]];
        let old_model = make_midi(vec![
            (5, 0, 100, 0, 90),
            (5, 0, 200, 1, 80),
            (6, 50, 150, 0, 70),
        ]);
        let new_model = make_midi(vec![
            (5, 10, 120, 0, 120),
            (5, 0, 200, 1, 80),
            (5, 250, 280, 0, 100),
            (6, 50, 150, 0, 70),
        ]);
        let mut revisions = [0u64; KEY_COUNT];
        let old_tv = vec![true, true];
        let new_tv = vec![true, false];
        let old_hidden: HashSet<(u16, u32, u8)> = HashSet::new();
        let new_hidden: HashSet<(u16, u32, u8)> = [(0, 50, 6)].into_iter().collect();

        let (inc_target, inc_view) = make_target(&device, pw, ph);
        let (ref_target, ref_view) = make_target(&device, pw, ph);
        let (job, view) = render_job_view(pw, ph, 0.1, 0.0, &colors);
        let mut inc = setup_renderer(&device, &queue, &job);
        let mut reference = setup_renderer(&device, &queue, &job);
        let mut inc_cache = UploadCache::default();
        let mut ref_cache = UploadCache::default();
        upload_state(
            &mut inc,
            &old_model,
            &old_tv,
            &old_hidden,
            &revisions,
            &mut inc_cache,
        );

        // 同帧：改 key5 音符、插入新音符；同时切轨显隐、隐藏 key6 音符。
        let mut pending = vec![yinhe_editor_core::history::NoteDelta {
            before: vec![(
                yinhe_types::Note {
                    id: 1,
                    start_tick: 0,
                    end_tick: 100,
                    velocity: 90,
                    track: 0,
                },
                5,
            )],
            after: vec![
                (
                    yinhe_types::Note {
                        id: 1,
                        start_tick: 10,
                        end_tick: 120,
                        velocity: 120,
                        track: 0,
                    },
                    5,
                ),
                (
                    yinhe_types::Note {
                        id: 4,
                        start_tick: 250,
                        end_tick: 280,
                        velocity: 100,
                        track: 0,
                    },
                    5,
                ),
            ],
        }];
        revisions[5] = 1;
        upload_state_with(
            &mut inc,
            &new_model,
            &new_tv,
            &new_hidden,
            &revisions,
            &mut inc_cache,
            2,
            Some(&mut pending),
        );
        assert!(pending.is_empty(), "同帧变化应消费增量日志");

        upload_state(
            &mut reference,
            &new_model,
            &new_tv,
            &new_hidden,
            &revisions,
            &mut ref_cache,
        );
        let view_ppus = [(0.1f32, "summary"), (0.5, "raw")];
        for (ppu, tag) in view_ppus {
            let v = yinhe_types::PianoRollView {
                base: yinhe_types::TimelineViewBase {
                    pixels_per_tick: ppu,
                    ..view.base.clone()
                },
                ..view.clone()
            };
            let uniforms = yinhe_wgpu::build_render_job(
                pw,
                ph,
                &v,
                &yinhe_core::Selection::default(),
                &colors,
                0.0,
                false,
                0,
            )
            .uniforms;
            inc.upload_uniforms(uniforms);
            reference.upload_uniforms(uniforms);
            draw_to(&device, &queue, &mut inc, &inc_view, pw, ph);
            draw_to(&device, &queue, &mut reference, &ref_view, pw, ph);
            let a = read_rgba(&device, &queue, &inc_target, pw, ph);
            let b = read_rgba(&device, &queue, &ref_target, pw, ph);
            assert_eq!(a, b, "{tag}: 同帧编辑+显隐+隐藏应与干净上传一致");
        }
    }

    /// 修订增量路径必须真正上传发生修订变化的 key。
    #[test]
    fn revision_incremental_uploads_dirty_key() {
        let Some((device, queue)) = headless_components() else {
            return;
        };
        let mut renderer = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        let model = make_stress_model(1, 1000);
        let mut note_revisions = model.note_revisions;
        let hidden = HashSet::new();
        let tv = vec![true];
        let mut cache = UploadCache::default();
        upload_state(
            &mut renderer,
            &model,
            &tv,
            &hidden,
            &note_revisions,
            &mut cache,
        );
        let key = 5u8;
        let initial_revision = note_revisions[key as usize];
        assert_eq!(
            renderer.uploaded_key_revisions()[key as usize],
            initial_revision
        );

        note_revisions[key as usize] = initial_revision + 1;
        let mut doc_cache = cache;
        doc_cache.last_cull_revision_only = 0;
        upload(GpuUploadState {
            pianoroll: &mut renderer,
            midi: Some(&model),
            revision: 2,
            note_revisions: &note_revisions,
            lod_enabled: false,
            track_visible: &tv,
            track_selected: &HashSet::new(),
            hidden_notes: &hidden,
            tv_hash: yinhe_wgpu::hash_bools(&tv),
            hidden_hash: yinhe_wgpu::hash_hidden(&hidden),
            last_cull_revision: &mut doc_cache.last_cull_revision,
            last_cull_revision_only: &mut doc_cache.last_cull_revision_only,
            last_hidden_hash: &mut doc_cache.last_hidden_hash,
            last_tv_hash: &mut doc_cache.last_tv_hash,
            last_hidden_keys: &mut doc_cache.last_hidden_keys,
            cancel: None,
            pending_note_deltas: None,
        });
        assert_eq!(
            renderer.uploaded_key_revisions()[key as usize],
            initial_revision + 1,
            "修订号变化的 key 必须被增量上传并更新已上传修订"
        );
    }

    /// 纯决策：note_key 早退条件（含 cull 未 ready 的 0 碰撞回归）。
    #[test]
    fn can_skip_upload_requires_cull_ready() {
        assert!(can_skip_upload(true, 123, 123));
        assert!(!can_skip_upload(true, 124, 123));
        assert!(!can_skip_upload(false, 0, 0));
    }

    fn render_job_view(
        pw: u32,
        ph: u32,
        ppu: f32,
        scroll_x: f32,
        track_colors: &[[f32; 4]],
    ) -> (yinhe_wgpu::PianorollRenderJob, yinhe_types::PianoRollView) {
        let view_data = yinhe_types::PianoRollView {
            key_height: 20.0,
            viewport_h: ph as f32,
            main_size: 0.0,
            orientation: yinhe_types::Orientation::Horizontal,
            scope_ticks: None,
            scope_viewport_w: 0.0,
            base: yinhe_types::TimelineViewBase {
                pixels_per_tick: ppu,
                scroll_x,
                scroll_y: 2000.0,
                left_panel_width: 60.0,
                dirty: true,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            layout: yinhe_types::PitchLayout::default(),
            square_lock_ticks: None,
        };
        let job = yinhe_wgpu::build_render_job(
            pw,
            ph,
            &view_data,
            &yinhe_core::Selection::default(),
            track_colors,
            0.0,
            false,
            0,
        );
        (job, view_data)
    }

    fn diff_px(a: &[u8], b: &[u8]) -> usize {
        a.as_chunks::<4>()
            .0
            .iter()
            .zip(b.as_chunks::<4>().0.iter())
            .filter(|(x, y)| x != y)
            .count()
    }

    fn model_notes(model: &MockMidi, key: u8) -> Vec<Note> {
        model.notes[key as usize].iter().copied().collect()
    }

    fn replace_model_notes(model: &mut MockMidi, key: u8, mut notes: Vec<Note>) {
        notes.sort_by_key(|n| n.start_tick);
        model.notes[key as usize] = NoteBucket::from_sorted(notes);
    }

    /// 增量编辑路径（原始层分段写/拷贝 + 全部摘要档段级替换）必须与
    /// 重新全量上传逐像素一致，且单音符等长编辑只写 12B、不搬移整键。
    #[test]
    fn incremental_edits_match_full_upload_and_touch_only_changed_data() {
        let Some((device, queue)) = headless_components() else {
            return;
        };
        let pw = 800u32;
        let ph = 600u32;
        let colors = [[0.2, 0.7, 1.0, 1.0], [1.0, 0.3, 0.2, 1.0]];
        let (job, _) = render_job_view(pw, ph, 0.1, 0.0, &colors);
        let mut model = make_midi(vec![
            (60, 0, 100, 0, 100),
            (60, 0, 200, 1, 80),
            (60, 50, 150, 0, 70),
            (60, 50, 150, 1, 90),
            (60, 100, 400, 0, 120),
            (60, 420, 460, 1, 60),
            (62, 10, 60, 0, 100),
            (62, 30, 90, 1, 90),
            (61, 70, 120, 0, 85),
        ]);
        let mut revisions = [0u64; KEY_COUNT];
        let tv = vec![true, true];
        let hidden: HashSet<(u16, u32, u8)> = HashSet::new();
        let (inc_target, inc_view) = make_target(&device, pw, ph);
        let (ref_target, ref_view) = make_target(&device, pw, ph);
        let mut inc = setup_renderer(&device, &queue, &job);
        let mut reference = setup_renderer(&device, &queue, &job);
        let mut inc_cache = UploadCache::default();
        let mut ref_cache = UploadCache::default();
        let mut revision = 1u64;
        upload_state_with(
            &mut inc,
            &model,
            &tv,
            &hidden,
            &revisions,
            &mut inc_cache,
            revision,
            None,
        );
        upload_state_with(
            &mut reference,
            &model,
            &tv,
            &hidden,
            &revisions,
            &mut ref_cache,
            revision,
            None,
        );

        let compare_views = |inc: &mut InstanceRenderer,
                             reference: &mut InstanceRenderer,
                             device: &wgpu::Device,
                             queue: &wgpu::Queue,
                             label: &str| {
            for (ppu, scroll_x, tag) in [
                (0.1f32, 0.0f32, "summary16"),
                (0.04, 0.0, "summary64"),
                (0.01, 0.0, "summary256"),
                (0.002, 0.0, "summary1024"),
                (0.5, 0.0, "raw"),
            ] {
                let view = yinhe_types::PianoRollView {
                    key_height: 20.0,
                    viewport_h: ph as f32,
                    main_size: 0.0,
                    orientation: yinhe_types::Orientation::Horizontal,
                    scope_ticks: None,
                    scope_viewport_w: 0.0,
                    base: yinhe_types::TimelineViewBase {
                        pixels_per_tick: ppu,
                        scroll_x,
                        scroll_y: 2000.0,
                        left_panel_width: 60.0,
                        dirty: true,
                        track_panel_row_height: 40.0,
                        track_panel_scroll_y: 0.0,
                        follow_target: None,
                        follow_anim_start: 0.0,
                        follow_anim_elapsed: 0.0,
                    },
                    layout: yinhe_types::PitchLayout::default(),
                    square_lock_ticks: None,
                };
                let uniforms = yinhe_wgpu::build_render_job(
                    pw,
                    ph,
                    &view,
                    &yinhe_core::Selection::default(),
                    &colors,
                    0.0,
                    false,
                    0,
                )
                .uniforms;
                inc.upload_uniforms(uniforms);
                reference.upload_uniforms(uniforms);
                draw_to(device, queue, inc, &inc_view, pw, ph);
                draw_to(device, queue, reference, &ref_view, pw, ph);
                let a = read_rgba(device, queue, &inc_target, pw, ph);
                let b = read_rgba(device, queue, &ref_target, pw, ph);
                assert_eq!(
                    diff_px(&a, &b),
                    0,
                    "{label}/{tag}: 增量上传与全量重传必须逐像素一致"
                );
            }
        };
        compare_views(&mut inc, &mut reference, &device, &queue, "init");

        let step_edit = |inc: &mut InstanceRenderer,
                         reference: &mut InstanceRenderer,
                         model: &MockMidi,
                         delta: NoteDelta,
                         revisions: &mut [u64; KEY_COUNT],
                         inc_cache: &mut UploadCache,
                         ref_cache: &mut UploadCache,
                         revision: &mut u64,
                         label: &str|
         -> yinhe_wgpu::GpuUploadStats {
            for (_, key) in delta.before.iter().chain(delta.after.iter()) {
                revisions[*key as usize] += 1;
            }
            *revision += 1;
            let mut pending = vec![delta];
            let before = inc.gpu_upload_stats();
            upload_state_with(
                inc,
                model,
                &tv,
                &hidden,
                revisions,
                inc_cache,
                *revision,
                Some(&mut pending),
            );
            assert!(pending.is_empty(), "{label}: 增量日志应被消费");
            let stats_diff = {
                let after = inc.gpu_upload_stats();
                yinhe_wgpu::GpuUploadStats {
                    note_bytes: after.note_bytes - before.note_bytes,
                    note_calls: after.note_calls - before.note_calls,
                    summary_bytes: after.summary_bytes - before.summary_bytes,
                    summary_calls: after.summary_calls - before.summary_calls,
                    copy_bytes: after.copy_bytes - before.copy_bytes,
                    copy_calls: after.copy_calls - before.copy_calls,
                    ..Default::default()
                }
            };
            reference.clear_cull();
            *ref_cache = UploadCache::default();
            upload_state_with(
                reference, model, &tv, &hidden, revisions, ref_cache, *revision, None,
            );
            stats_diff
        };

        // 0) 纯修订号变化：0 字节、0 调用。
        revision += 1;
        let before = inc.gpu_upload_stats();
        upload_state_with(
            &mut inc,
            &model,
            &tv,
            &hidden,
            &revisions,
            &mut inc_cache,
            revision,
            None,
        );
        let after = inc.gpu_upload_stats();
        assert_eq!(after.note_bytes, before.note_bytes);
        assert_eq!(after.summary_bytes, before.summary_bytes);
        assert_eq!(after.copy_calls, before.copy_calls);

        // 1) 速度修改（排序不变）：只写 12B 原始实例，无 GPU 搬移。
        let mut key60 = model_notes(&model, 60);
        let target = key60
            .iter_mut()
            .find(|n| n.start_tick == 420 && n.id != 0)
            .expect("target note");
        let old = *target;
        target.velocity = 127;
        let new = *target;
        replace_model_notes(&mut model, 60, key60);
        let delta = NoteDelta {
            before: vec![(old, 60)],
            after: vec![(new, 60)],
        };
        let st = step_edit(
            &mut inc,
            &mut reference,
            &model,
            delta,
            &mut revisions,
            &mut inc_cache,
            &mut ref_cache,
            &mut revision,
            "velocity",
        );
        assert_eq!(st.note_bytes, 12, "等长单音符力度修改只写 12B");
        assert_eq!(st.note_calls, 1);
        assert_eq!(st.copy_calls, 0, "排序不变不得搬移");
        compare_views(&mut inc, &mut reference, &device, &queue, "velocity");

        // 2) 块内移动起点（同 key 重排）：走 GPU 拷贝，CPU 写入小。
        let mut key60 = model_notes(&model, 60);
        let idx = key60
            .iter()
            .position(|n| n.start_tick == 420)
            .expect("note");
        let old = key60[idx];
        key60[idx].start_tick = 280;
        key60[idx].end_tick = 320;
        let new = key60[idx];
        replace_model_notes(&mut model, 60, key60);
        let st = step_edit(
            &mut inc,
            &mut reference,
            &model,
            NoteDelta {
                before: vec![(old, 60)],
                after: vec![(new, 60)],
            },
            &mut revisions,
            &mut inc_cache,
            &mut ref_cache,
            &mut revision,
            "move-in-key",
        );
        assert!(st.copy_calls > 0, "重排应走 GPU 搬移");
        compare_views(&mut inc, &mut reference, &device, &queue, "move-in-key");

        // 3) 变长/改 gate（同 key 同块计数不变，但终点变长）。
        let mut key60 = model_notes(&model, 60);
        let idx = key60
            .iter()
            .position(|n| n.start_tick == 280)
            .expect("note");
        let old = key60[idx];
        key60[idx].end_tick = 500;
        let new = key60[idx];
        replace_model_notes(&mut model, 60, key60);
        step_edit(
            &mut inc,
            &mut reference,
            &model,
            NoteDelta {
                before: vec![(old, 60)],
                after: vec![(new, 60)],
            },
            &mut revisions,
            &mut inc_cache,
            &mut ref_cache,
            &mut revision,
            "resize",
        );
        compare_views(&mut inc, &mut reference, &device, &queue, "resize");

        // 4) 插入新音符（数量变化）：新 buffer 拷贝 + 新段写入。
        let mut key60 = model_notes(&model, 60);
        let inserted = Note {
            id: 9001,
            start_tick: 160,
            end_tick: 220,
            velocity: 77,
            track: 1,
        };
        key60.push(inserted);
        replace_model_notes(&mut model, 60, key60);
        let st = step_edit(
            &mut inc,
            &mut reference,
            &model,
            NoteDelta {
                before: vec![],
                after: vec![(inserted, 60)],
            },
            &mut revisions,
            &mut inc_cache,
            &mut ref_cache,
            &mut revision,
            "insert",
        );
        assert!(st.copy_calls > 0 && st.note_bytes <= 12);
        compare_views(&mut inc, &mut reference, &device, &queue, "insert");

        // 5) 删除一个音符（数量变化）。
        let mut key62 = model_notes(&model, 62);
        let removed = key62
            .iter()
            .copied()
            .find(|n| n.start_tick == 30)
            .expect("note");
        key62.retain(|n| n.id != removed.id);
        replace_model_notes(&mut model, 62, key62);
        step_edit(
            &mut inc,
            &mut reference,
            &model,
            NoteDelta {
                before: vec![(removed, 62)],
                after: vec![],
            },
            &mut revisions,
            &mut inc_cache,
            &mut ref_cache,
            &mut revision,
            "delete",
        );
        compare_views(&mut inc, &mut reference, &device, &queue, "delete");

        // 6) 跨 key 移动（旧 key 删除 + 新 key 插入，长音跨块摘要）。
        let mut key61 = model_notes(&model, 61);
        let old = key61
            .iter()
            .copied()
            .find(|n| n.start_tick == 70)
            .expect("note");
        key61.retain(|n| n.id != old.id);
        replace_model_notes(&mut model, 61, key61);
        let moved = Note {
            id: old.id,
            start_tick: 120,
            end_tick: 700,
            velocity: old.velocity,
            track: old.track,
        };
        let mut key64 = model_notes(&model, 64);
        key64.push(moved);
        replace_model_notes(&mut model, 64, key64);
        step_edit(
            &mut inc,
            &mut reference,
            &model,
            NoteDelta {
                before: vec![(old, 61)],
                after: vec![(moved, 64)],
            },
            &mut revisions,
            &mut inc_cache,
            &mut ref_cache,
            &mut revision,
            "cross-key-move",
        );
        compare_views(&mut inc, &mut reference, &device, &queue, "cross-key-move");

        // 7) 跨块远移 + 改轨（旧/新摘要块不相邻，校验多段 patch 与块数变化）。
        let mut key60 = model_notes(&model, 60);
        let old = key60
            .iter()
            .copied()
            .find(|n| n.start_tick == 100 && n.end_tick == 400)
            .expect("long note");
        let oi = key60.iter().position(|n| n.id == old.id).expect("idx");
        key60[oi].start_tick = 3600;
        key60[oi].end_tick = 3700;
        key60[oi].track = 1;
        let new = key60[oi];
        replace_model_notes(&mut model, 60, key60);
        step_edit(
            &mut inc,
            &mut reference,
            &model,
            NoteDelta {
                before: vec![(old, 60)],
                after: vec![(new, 60)],
            },
            &mut revisions,
            &mut inc_cache,
            &mut ref_cache,
            &mut revision,
            "far-move-track",
        );
        compare_views(&mut inc, &mut reference, &device, &queue, "far-move-track");

        // 8) 同一帧内两次修改同一音符：合并日志后只应用最终状态。
        let mut key60 = model_notes(&model, 60);
        let old = key60
            .iter()
            .copied()
            .find(|n| n.start_tick == 0 && n.end_tick == 100)
            .expect("note");
        let mid = Note {
            velocity: 110,
            ..old
        };
        let fin = Note {
            velocity: 125,
            ..old
        };
        let oi = key60.iter().position(|n| n.id == old.id).expect("idx");
        key60[oi] = fin;
        replace_model_notes(&mut model, 60, key60);
        revisions[60] += 1;
        revision += 1;
        let mut pending = vec![
            NoteDelta {
                before: vec![(old, 60)],
                after: vec![(mid, 60)],
            },
            NoteDelta {
                before: vec![(mid, 60)],
                after: vec![(fin, 60)],
            },
        ];
        upload_state_with(
            &mut inc,
            &model,
            &tv,
            &hidden,
            &revisions,
            &mut inc_cache,
            revision,
            Some(&mut pending),
        );
        assert!(pending.is_empty());
        reference.clear_cull();
        ref_cache = UploadCache::default();
        upload_state_with(
            &mut reference,
            &model,
            &tv,
            &hidden,
            &revisions,
            &mut ref_cache,
            revision,
            None,
        );
        compare_views(&mut inc, &mut reference, &device, &queue, "coalesced");
    }

    /// 生产编辑日志链路：Document 的 add/set_end/delete 与 undo/redo 写入
    /// pending_gpu_note_deltas，增量上传消费后逐像素等同全量重传；无变化编辑
    /// 不产生日志/写入，旁观音符不受影响。
    #[test]
    fn document_edit_and_undo_redo_flow_matches_full_upload() {
        let Some((device, queue)) = headless_components() else {
            return;
        };
        let pw = 800u32;
        let ph = 600u32;
        let colors = [[0.2, 0.7, 1.0, 1.0], [1.0, 0.3, 0.2, 1.0]];
        let (job, _) = render_job_view(pw, ph, 0.1, 0.0, &colors);
        let mut doc = Document::empty();
        let tv = vec![true; 16];

        let add = |doc: &mut Document, track: u16, key: u8, start: u32, end: u32, vel: u8| {
            let before = doc.capture_snapshot();
            let ev = NoteEvent {
                id: 0,
                start_tick: start,
                end_tick: end,
                key,
                velocity: vel,
            };
            let action = doc.add_note(track, ev).expect("add_note");
            doc.push_undo(action, "add", before);
        };
        add(&mut doc, 1, 60, 0, 100, 90);
        add(&mut doc, 1, 60, 50, 150, 80);
        add(&mut doc, 2, 60, 420, 460, 60);
        add(&mut doc, 1, 62, 30, 90, 100);
        add(&mut doc, 2, 64, 70, 120, 70);

        let (inc_target, inc_view) = make_target(&device, pw, ph);
        let (ref_target, ref_view) = make_target(&device, pw, ph);
        let mut inc = setup_renderer(&device, &queue, &job);
        let mut reference = setup_renderer(&device, &queue, &job);
        let mut inc_cache = UploadCache::default();
        let mut ref_cache = UploadCache::default();
        let hidden: HashSet<(u16, u32, u8)> = HashSet::new();

        // 初始上传（全量；日志一并清空）。
        for (r, c) in [(&mut inc, &mut inc_cache), (&mut reference, &mut ref_cache)] {
            upload_state_with(
                r,
                doc.data.model.as_ref(),
                &tv,
                &hidden,
                &doc.data.model.note_revisions,
                c,
                doc.data.revision,
                Some(&mut doc.data.pending_gpu_note_deltas),
            );
        }
        assert!(doc.data.pending_gpu_note_deltas.is_empty());

        let compare = |inc: &mut InstanceRenderer,
                       reference: &mut InstanceRenderer,
                       inc_cache: &mut UploadCache,
                       ref_cache: &mut UploadCache,
                       doc: &mut Document,
                       label: &str| {
            let before = inc.gpu_upload_stats();
            upload_state_with(
                inc,
                doc.data.model.as_ref(),
                &tv,
                &hidden,
                &doc.data.model.note_revisions,
                inc_cache,
                doc.data.revision,
                Some(&mut doc.data.pending_gpu_note_deltas),
            );
            assert!(
                doc.data.pending_gpu_note_deltas.is_empty(),
                "{label}: 日志应被增量上传消费"
            );
            let after = inc.gpu_upload_stats();
            let diff = yinhe_wgpu::GpuUploadStats {
                note_bytes: after.note_bytes - before.note_bytes,
                note_calls: after.note_calls - before.note_calls,
                summary_bytes: after.summary_bytes - before.summary_bytes,
                summary_calls: after.summary_calls - before.summary_calls,
                copy_bytes: after.copy_bytes - before.copy_bytes,
                copy_calls: after.copy_calls - before.copy_calls,
                ..Default::default()
            };
            reference.clear_cull();
            *ref_cache = UploadCache::default();
            upload_state_with(
                reference,
                doc.data.model.as_ref(),
                &tv,
                &hidden,
                &doc.data.model.note_revisions,
                ref_cache,
                doc.data.revision,
                None,
            );
            for (ppu, tag) in [(0.1f32, "summary"), (0.5, "raw")] {
                let view = yinhe_types::PianoRollView {
                    key_height: 20.0,
                    viewport_h: ph as f32,
                    main_size: 0.0,
                    orientation: yinhe_types::Orientation::Horizontal,
                    scope_ticks: None,
                    scope_viewport_w: 0.0,
                    base: yinhe_types::TimelineViewBase {
                        pixels_per_tick: ppu,
                        scroll_x: 0.0,
                        scroll_y: 2000.0,
                        left_panel_width: 60.0,
                        dirty: true,
                        track_panel_row_height: 40.0,
                        track_panel_scroll_y: 0.0,
                        follow_target: None,
                        follow_anim_start: 0.0,
                        follow_anim_elapsed: 0.0,
                    },
                    layout: yinhe_types::PitchLayout::default(),
                    square_lock_ticks: None,
                };
                let uniforms = yinhe_wgpu::build_render_job(
                    pw,
                    ph,
                    &view,
                    &yinhe_core::Selection::default(),
                    &colors,
                    0.0,
                    false,
                    0,
                )
                .uniforms;
                inc.upload_uniforms(uniforms);
                reference.upload_uniforms(uniforms);
                draw_to(&device, &queue, inc, &inc_view, pw, ph);
                draw_to(&device, &queue, reference, &ref_view, pw, ph);
                let a = read_rgba(&device, &queue, &inc_target, pw, ph);
                let b = read_rgba(&device, &queue, &ref_target, pw, ph);
                assert_eq!(diff_px(&a, &b), 0, "{label}/{tag}: 像素不一致");
            }
            diff
        };

        // 1) 修改唯一音符的 end_tick（排序不变）→ 12B 直接写。
        let note = {
            let bucket = &doc.data.model.notes[60];
            *bucket.iter().find(|n| n.start_tick == 420).expect("note")
        };
        let before = doc.capture_snapshot();
        let action = doc
            .set_note_end_tick(60, note.start_tick, note.track, note.id, 500)
            .expect("set end");
        doc.push_undo(action, "set-end", before);
        let diff = compare(
            &mut inc,
            &mut reference,
            &mut inc_cache,
            &mut ref_cache,
            &mut doc,
            "set-end",
        );
        assert_eq!(diff.note_bytes, 12, "单音符等长/排序不变修改只写 12B");
        assert_eq!(diff.note_calls, 1);
        assert_eq!(diff.copy_calls, 0);

        // 2) 旁观 key 的删除：只动 key 62。
        let victim = *doc.data.model.notes[62]
            .iter()
            .find(|n| n.start_tick == 30)
            .expect("note");
        let before = doc.capture_snapshot();
        let action = doc
            .delete_single_note(victim.track, victim.start_tick, 62)
            .expect("delete");
        doc.push_undo(action, "delete", before);
        compare(
            &mut inc,
            &mut reference,
            &mut inc_cache,
            &mut ref_cache,
            &mut doc,
            "delete",
        );
        assert!(doc.data.model.notes[64].iter().any(|n| n.start_tick == 70));

        // 3) 新增音符到 key 60。
        add(&mut doc, 2, 60, 200, 260, 77);
        compare(
            &mut inc,
            &mut reference,
            &mut inc_cache,
            &mut ref_cache,
            &mut doc,
            "add",
        );

        // 4) 连续两次撤销（撤销新增、删除）与重做（删除恢复）。
        assert!(doc.undo());
        compare(
            &mut inc,
            &mut reference,
            &mut inc_cache,
            &mut ref_cache,
            &mut doc,
            "undo-add",
        );
        assert!(doc.undo());
        compare(
            &mut inc,
            &mut reference,
            &mut inc_cache,
            &mut ref_cache,
            &mut doc,
            "undo-delete",
        );
        assert!(doc.redo());
        compare(
            &mut inc,
            &mut reference,
            &mut inc_cache,
            &mut ref_cache,
            &mut doc,
            "redo-delete",
        );

        // 5) 无变化编辑不写日志、不推进 revision、不写 GPU。
        let rev_before = doc.data.revision;
        let pending_len = doc.data.pending_gpu_note_deltas.len();
        let cur = *doc.data.model.notes[60]
            .iter()
            .find(|n| n.start_tick == 420)
            .expect("note");
        let same_end = doc.set_note_end_tick(60, cur.start_tick, cur.track, cur.id, cur.end_tick);
        assert!(same_end.is_none(), "无变化编辑不应产生 undo action");
        assert_eq!(doc.data.revision, rev_before);
        assert_eq!(doc.data.pending_gpu_note_deltas.len(), pending_len);
        let before = inc.gpu_upload_stats();
        upload_state_with(
            &mut inc,
            doc.data.model.as_ref(),
            &tv,
            &hidden,
            &doc.data.model.note_revisions,
            &mut inc_cache,
            doc.data.revision,
            Some(&mut doc.data.pending_gpu_note_deltas),
        );
        let after = inc.gpu_upload_stats();
        assert_eq!(after.note_bytes, before.note_bytes);
        assert_eq!(after.summary_bytes, before.summary_bytes);
        assert_eq!(after.copy_calls, before.copy_calls);
    }

    /// 流式上传取消与半成品清理：取消后不留下部分 key/摘要；切换文档清空旧    /// 流式上传取消与半成品清理：取消后不留下部分 key/摘要；切换文档清空旧
    /// 资源后重新全量上传，画面只包含新内容；完整流式上传与普通上传逐像素一致。
    #[test]
    fn streaming_upload_cancel_and_partial_release() {
        let Some((device, queue)) = headless_components() else {
            return;
        };
        let pw = 800u32;
        let ph = 600u32;
        let colors = [[0.2, 0.7, 1.0, 1.0]];
        let (job, _) = render_uniforms_and_colors(pw, ph, &colors);
        let old_model = make_midi(vec![(5, 0, 100, 0, 100), (7, 50, 150, 0, 80)]);
        let new_model = make_midi(vec![(5, 40, 80, 0, 90), (9, 120, 300, 0, 70)]);
        let tv = vec![true];
        let hidden = HashSet::new();
        let revisions = [0u64; KEY_COUNT];

        let (ref_target, ref_view) = make_target(&device, pw, ph);
        let mut reference = setup_renderer(&device, &queue, &job);
        let mut ref_cache = UploadCache::default();
        upload_state(
            &mut reference,
            &new_model,
            &tv,
            &hidden,
            &revisions,
            &mut ref_cache,
        );
        draw_to(&device, &queue, &mut reference, &ref_view, pw, ph);
        let ref_img = read_rgba(&device, &queue, &ref_target, pw, ph);

        let (gpu_target, gpu_view) = make_target(&device, pw, ph);
        let mut renderer = setup_renderer(&device, &queue, &job);
        let mut cache = UploadCache::default();
        let cancel = std::sync::atomic::AtomicBool::new(true);
        upload(GpuUploadState {
            pianoroll: &mut renderer,
            midi: Some(&old_model),
            revision: 1,
            note_revisions: &revisions,
            lod_enabled: true,
            track_visible: &tv,
            track_selected: &HashSet::new(),
            hidden_notes: &hidden,
            tv_hash: yinhe_wgpu::hash_bools(&tv),
            hidden_hash: yinhe_wgpu::hash_hidden(&hidden),
            last_cull_revision: &mut cache.last_cull_revision,
            last_cull_revision_only: &mut cache.last_cull_revision_only,
            last_hidden_hash: &mut cache.last_hidden_hash,
            last_tv_hash: &mut cache.last_tv_hash,
            last_hidden_keys: &mut cache.last_hidden_keys,
            cancel: Some(&cancel),
            pending_note_deltas: None,
        });
        assert!(
            !renderer.cull_ready(),
            "取消的流式上传不得留下部分 key 使 cull_ready 提前为真"
        );
        assert!(
            renderer.uploaded_key_revisions().iter().all(|&r| r == 0),
            "取消后不得更新已上传修订"
        );

        // 模拟切文档/关闭前只上传了部分 key 的半成品，再清空并上传新文档。
        renderer.begin_streaming_cull_upload();
        let partial = yinhe_wgpu::build_key_notes(&old_model, 5, &hidden, &[]);
        assert!(renderer.stream_upload_key_raw(5, &partial, 1));
        let s0 = yinhe_wgpu::build_key_summary_from_source(&old_model, 5, 16, &tv, &hidden);
        assert!(renderer.stream_upload_key_summary(0, 5, &s0));
        renderer.flush_cull_stream_writes();
        renderer.begin_streaming_cull_upload();
        assert!(!renderer.cull_ready());
        assert!(renderer.uploaded_key_revisions().iter().all(|&r| r == 0));

        cancel.store(false, std::sync::atomic::Ordering::SeqCst);
        upload_state(
            &mut renderer,
            &new_model,
            &tv,
            &hidden,
            &revisions,
            &mut cache,
        );
        assert!(renderer.cull_ready());
        assert!(renderer.summary_ready());
        draw_to(&device, &queue, &mut renderer, &gpu_view, pw, ph);
        let gpu_img = read_rgba(&device, &queue, &gpu_target, pw, ph);
        assert_eq!(gpu_img, ref_img, "取消/清理后重新上传必须只显示新文档");
        let non_black = gpu_img
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] > 8 || p[1] > 8 || p[2] > 8)
            .count();
        assert!(non_black > 0, "视口内应有摘要段");
    }

    /// 纯决策：hash 组合入口 `from_hashes` 与按输入现算等价。
    #[test]
    fn note_buffer_key_from_hashes_matches_new() {
        let tv = vec![true, false, true];
        let hidden: HashSet<(u16, u32, u8)> = [(0, 120, 1), (1, 240, 2)].into_iter().collect();
        let tv_hash = yinhe_wgpu::hash_bools(&tv);
        let hidden_hash = yinhe_wgpu::hash_hidden(&hidden);
        assert_eq!(
            yinhe_wgpu::NoteBufferKey::from_hashes(42, tv_hash, hidden_hash).value(),
            42 ^ tv_hash ^ hidden_hash
        );
    }

    /// hidden 变化（拖拽按下/取消）走按 key 增量重建，恢复后逐像素一致。
    #[test]
    fn hidden_change_incremental_rebuild() {
        let Some((device, queue)) = headless_components() else {
            return;
        };
        let pw = 800u32;
        let ph = 600u32;
        let (target, target_view) = make_target(&device, pw, ph);
        let model = make_stress_model(1, 1000);
        let note_revisions = model.note_revisions;
        let tv = vec![true];
        let colors = [[0.2, 0.7, 1.0, 1.0]];
        let (job, _) = render_uniforms_and_colors(pw, ph, &colors);
        let mut renderer = setup_renderer(&device, &queue, &job);
        let mut cache = UploadCache::default();
        let empty = HashSet::new();
        upload_state(
            &mut renderer,
            &model,
            &tv,
            &empty,
            &note_revisions,
            &mut cache,
        );
        draw_to(&device, &queue, &mut renderer, &target_view, pw, ph);
        let px0 = read_rgba(&device, &queue, &target, pw, ph);

        let mut hidden: HashSet<(u16, u32, u8)> = HashSet::new();
        for n in (0..1000u32).filter(|n| n % 128 == 10) {
            hidden.insert((0, n * 120, 10));
        }
        upload_state(
            &mut renderer,
            &model,
            &tv,
            &hidden,
            &note_revisions,
            &mut cache,
        );
        draw_to(&device, &queue, &mut renderer, &target_view, pw, ph);
        let px1 = read_rgba(&device, &queue, &target, pw, ph);
        assert_ne!(px1, px0, "hidden 的音符应从显示中消失");

        upload_state(
            &mut renderer,
            &model,
            &tv,
            &empty,
            &note_revisions,
            &mut cache,
        );
        draw_to(&device, &queue, &mut renderer, &target_view, pw, ph);
        let px2 = read_rgba(&device, &queue, &target, pw, ph);
        assert_eq!(px2, px0, "取消拖拽后应逐像素恢复");
    }

    /// 摘要层切轨：第一帧就必须等于按当前显隐从源重算的 CPU 参考画面；
    /// 连续隐藏第一、第二主导候选再恢复、多轨同时修改都逐像素一致。
    #[test]
    fn track_visibility_summary_first_frame_matches_cpu_reference() {
        let Some((device, queue)) = headless_components() else {
            return;
        };
        let pw = 800u32;
        let ph = 600u32;
        let colors = [
            [0.2, 0.7, 1.0, 1.0],
            [1.0, 0.2, 0.2, 1.0],
            [0.2, 1.0, 0.3, 1.0],
        ];
        let (job, _) = render_uniforms_and_colors(pw, ph, &colors);
        // ppu=0.1 → 16 tick 摘要档。三条轨道同键同块，存在票数/起止/力度差异。
        let model = make_midi(vec![
            (5, 0, 200, 0, 90),
            (5, 30, 50, 0, 60),
            (5, 10, 150, 1, 127),
            (5, 20, 120, 2, 100),
            (5, 300, 400, 0, 100),
            (5, 320, 360, 1, 70),
            (5, 330, 390, 2, 110),
        ]);
        let revisions = [0u64; KEY_COUNT];
        let empty = HashSet::new();
        let block = *yinhe_wgpu::SUMMARY_BLOCK_TICKS.last().unwrap();
        let (ref_target, ref_view) = make_target(&device, pw, ph);
        let (gpu_target, gpu_view) = make_target(&device, pw, ph);
        let mut ref_renderer = setup_renderer(&device, &queue, &job);
        let mut gpu_renderer = setup_renderer(&device, &queue, &job);
        let mut cache = UploadCache::default();

        let mut ref_key = 0u64;
        for tv in [
            vec![true, true, true],
            vec![false, true, true],  // 隐藏第一候选 track0 → track1
            vec![false, false, true], // 隐藏第二候选 track1 → track2
            vec![false, true, true],
            vec![true, false, true],
            vec![true, true, true],
            vec![false, true, false],
            vec![true, true, true],
        ] {
            upload_state(
                &mut gpu_renderer,
                &model,
                &tv,
                &empty,
                &revisions,
                &mut cache,
            );
            draw_to(&device, &queue, &mut gpu_renderer, &gpu_view, pw, ph);
            let gpu_img = read_rgba(&device, &queue, &gpu_target, pw, ph);

            // 独立 CPU 参考：从源按当前显隐构建同一档摘要，走 legacy 绘制。
            let (summary, _) = yinhe_wgpu::build_summary_from_source(&model, block, &tv, &empty);
            ref_renderer.upload_track_colors(&job.track_colors);
            ref_renderer.upload_selection(&job.selection);
            ref_renderer.upload_uniforms(job.uniforms);
            ref_key += 1;
            ref_renderer.upload_owned_notes(0, ref_key, summary);
            draw_to(&device, &queue, &mut ref_renderer, &ref_view, pw, ph);
            let ref_img = read_rgba(&device, &queue, &ref_target, pw, ph);
            let diff = gpu_img
                .as_chunks::<4>()
                .0
                .iter()
                .zip(ref_img.as_chunks::<4>().0.iter())
                .filter(|(a, b)| a != b)
                .count();
            let non_black = gpu_img
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[0] > 8 || p[1] > 8 || p[2] > 8)
                .count();
            let ref_non_black = ref_img
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[0] > 8 || p[1] > 8 || p[2] > 8)
                .count();
            if diff != 0 {
                let sample: Vec<String> = gpu_img
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(ref_img.as_chunks::<4>().0.iter())
                    .enumerate()
                    .filter(|(_, (a, b))| a != b)
                    .take(6)
                    .map(|(i, (a, b))| format!("i={i} gpu={a:?} ref={b:?}"))
                    .collect();
                panic!(
                    "切轨 {:?} 后第一帧不一致 diff={diff} (gpu_nonblack={non_black} ref_nonblack={ref_non_black}) {sample:?}",
                    tv
                );
            }
            assert!(non_black > 0, "视口内应有可见摘要段");
        }
    }
}
