//! GPU cull 模式下的音符 buffer 上传逻辑。
//!
//! 策略：先尝试增量 per-key 上传，失败则回退全量上传。
//! - hidden_notes 变了 → 必须全量上传（影响 per-key 内容）
//! - revision 变了且 per-key revision 匹配 → 跳过（已上传）
//! - revision 变了且部分 key 不同 → 尝试增量（count 必须匹配）
//! - revision 变了且 count 不匹配 → 全量上传
//! - 仅 track_visible 变了 → 后台重建：`build_all_notes` 挪后台线程，
//!   完成后 UI 线程分帧上传（每帧 `KEYS_PER_FRAME` 个 key），期间 GPU
//!   用 track_mask 过滤旧 buffer，显示不闪错、UI 不卡顿。

#[cfg(test)]
mod architecture_bench;
#[cfg(test)]
mod retirement_bench;
#[cfg(test)]
mod retirement_synth;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};

use yinhe_core::YinModel;
use yinhe_types::{KEY_COUNT, NoteSource};
use yinhe_wgpu::{InstanceRenderer, NoteInstance};

/// 后台构建的产物：全量过滤后的音符 + per-key offsets + 构建时的 key revisions
/// + LOD 摘要（每档 `SUMMARY_BLOCK_TICKS` 一份）。
pub(crate) struct BuildResult {
    pub notes: Vec<NoteInstance>,
    pub offsets: [u32; KEY_COUNT + 1],
    pub revisions: [u64; KEY_COUNT],
    pub summaries: Vec<(Vec<NoteInstance>, [u32; KEY_COUNT + 1])>,
}

/// 按 `SUMMARY_BLOCK_TICKS` 的每个档位构建摘要（转发到 wgpu crate）。
/// 不设段数上限：细档（16）必须可用；显存由 `GpuBudget` 兜底。
pub(crate) fn build_summaries(
    notes: &[NoteInstance],
    offsets: &[u32; KEY_COUNT + 1],
) -> Vec<(Vec<NoteInstance>, [u32; KEY_COUNT + 1])> {
    yinhe_wgpu::build_summaries(notes, offsets)
}

/// 单 key 的全档位摘要（编辑增量路径）。
fn build_key_summaries(key: u8, notes: &[NoteInstance]) -> Vec<Vec<NoteInstance>> {
    yinhe_wgpu::SUMMARY_BLOCK_TICKS
        .iter()
        .map(|&block| yinhe_wgpu::build_key_summary(key, notes, block))
        .collect()
}

/// 全量上传音符 + 摘要（保证两层数据来自同一次构建）。
pub(crate) fn upload_all_with_summaries(
    pianoroll: &mut InstanceRenderer,
    notes: &[NoteInstance],
    offsets: &[u32; KEY_COUNT + 1],
    revisions: &[u64; KEY_COUNT],
    lod_enabled: bool,
) {
    pianoroll.upload_all_notes_for_cull(notes, offsets, revisions);
    if lod_enabled {
        let summaries = build_summaries(notes, offsets);
        pianoroll.upload_summary_for_cull(&summaries);
    }
}

/// 单 key 增量上传音符 + 摘要。返回 false 表示需回退全量（key 或摘要层缺失）。
pub(crate) fn upload_key_with_summaries(
    pianoroll: &mut InstanceRenderer,
    key: u8,
    notes: &[NoteInstance],
    revision: u64,
    lod_enabled: bool,
) -> bool {
    if !pianoroll.try_incremental_key_upload(key, notes, revision) {
        return false;
    }
    if !lod_enabled {
        return true;
    }
    for (level, summary) in build_key_summaries(key, notes).iter().enumerate() {
        if !pianoroll.try_incremental_summary_key(level, key, summary) {
            return false;
        }
    }
    true
}

/// Track 显隐后台重建状态机。
///
/// 仅 track_visible 变化（revision/hidden_notes 未变）时进入：
/// `Building`（后台线程 `build_all_notes`）→ `Uploading`（UI 线程分帧上传，
/// 每帧 `KEYS_PER_FRAME` 个 key）→ 完成。期间 `upload_track_mask` 已把当前
/// track_visible 发给 cull shader，旧 buffer 被双重过滤，显示正确。
///
/// revision 或 hidden_notes 变化 → 数据过期，调用方直接丢弃整个 pending
/// （后台线程 send 失败自动退出），后续帧走增量/全量路径。
pub(crate) enum CullRebuild {
    Building {
        rx: Receiver<BuildResult>,
        revision: u64,
        hidden_hash: u64,
        tv_hash: u64,
    },
    Uploading {
        /// 大载荷（全量音符 + offsets + key revisions）装箱，避免 enum 实例膨胀。
        data: Box<UploadData>,
        revision: u64,
        hidden_hash: u64,
        tv_hash: u64,
        next_key: u8,
    },
}

/// 分帧上传阶段持有的载荷。
pub(crate) struct UploadData {
    pub notes: Vec<NoteInstance>,
    pub offsets: [u32; KEY_COUNT + 1],
    pub revisions: [u64; KEY_COUNT],
    pub summaries: Vec<(Vec<NoteInstance>, [u32; KEY_COUNT + 1])>,
}

/// 每帧上传的 key 数量。1.64 亿音符全量约 2GB，128 key 分 32 帧传完，
/// 每帧 ~60MB memcpy + tick 索引重建，单帧开销控制在 ~10ms 内。
const KEYS_PER_FRAME: u8 = 4;

impl CullRebuild {
    pub(crate) fn revision(&self) -> u64 {
        match self {
            CullRebuild::Building { revision, .. } | CullRebuild::Uploading { revision, .. } => {
                *revision
            }
        }
    }

    pub(crate) fn hidden_hash(&self) -> u64 {
        match self {
            CullRebuild::Building { hidden_hash, .. }
            | CullRebuild::Uploading { hidden_hash, .. } => *hidden_hash,
        }
    }

    /// 构建/上传对应的 track_visible hash。
    pub(crate) fn tv_hash(&self) -> u64 {
        match self {
            CullRebuild::Building { tv_hash, .. } | CullRebuild::Uploading { tv_hash, .. } => {
                *tv_hash
            }
        }
    }
}

/// 启动后台全量重建。构建在独立线程执行（`build_all_notes` 内部 rayon 并行），
/// 完成后通过 channel 送回 UI 线程分帧上传。构建线程持有 `model` 的 Arc，
/// 期间模型被替换/关闭时旧数据仍安全（revision 变化会让 pending 被丢弃）。
///
/// 返回 `None` 表示线程 spawn 失败（栈内存不足等）：调用方降级为同步全量，
/// 绝不 panic。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub(crate) fn start_rebuild(
    model: Arc<YinModel>,
    hidden_notes: HashSet<(u16, u32, u8)>,
    track_visible: Vec<bool>,
    note_revisions: [u64; KEY_COUNT],
    lod_enabled: bool,
    revision: u64,
    hidden_hash: u64,
    tv_hash: u64,
) -> Option<CullRebuild> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("yinhe-cull-rebuild".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let (notes, offsets) =
                yinhe_wgpu::build_all_notes(model.as_ref(), &hidden_notes, &track_visible);
            let summaries = if lod_enabled {
                build_summaries(&notes, &offsets)
            } else {
                Vec::new()
            };
            let _ = tx.send(BuildResult {
                notes,
                offsets,
                revisions: note_revisions,
                summaries,
            });
        })
        .ok()?;
    Some(CullRebuild::Building {
        rx,
        revision,
        hidden_hash,
        tv_hash,
    })
}

/// 重建状态机的推进结果。
pub(crate) enum Advance {
    /// 仍在构建/上传中，本帧结束。
    InProgress,
    /// 全部 key 上传完成，携带构建时的 tv_hash（调用方对比当前值决定是否重启）。
    Done(u64),
    /// 后台线程异常退出（数据不完整），调用方应丢弃 pending 走同步路径。
    Failed,
}

/// 推进重建状态机一帧：
/// - `Building`：poll 后台线程的构建结果，收到后本帧立即转入上传。
/// - `Uploading`：上传 `KEYS_PER_FRAME` 个 key（`try_incremental_key_upload`
///   内部 GPU 写与 tick 索引重建并行），全部传完返回 `Done`。
pub(crate) fn advance_rebuild(
    rebuild: &mut CullRebuild,
    pianoroll: &mut InstanceRenderer,
) -> Advance {
    loop {
        match rebuild {
            CullRebuild::Building {
                rx,
                revision,
                hidden_hash,
                tv_hash,
            } => match rx.try_recv() {
                Ok(result) => {
                    *rebuild = CullRebuild::Uploading {
                        data: Box::new(UploadData {
                            notes: result.notes,
                            offsets: result.offsets,
                            revisions: result.revisions,
                            summaries: result.summaries,
                        }),
                        revision: *revision,
                        hidden_hash: *hidden_hash,
                        tv_hash: *tv_hash,
                        next_key: 0,
                    };
                    continue; // 本帧立即开始上传
                }
                Err(mpsc::TryRecvError::Empty) => return Advance::InProgress,
                Err(mpsc::TryRecvError::Disconnected) => return Advance::Failed,
            },
            CullRebuild::Uploading {
                data,
                tv_hash,
                next_key,
                ..
            } => {
                let mut n = 0u8;
                while n < KEYS_PER_FRAME && *next_key < 128 {
                    let key = *next_key;
                    let lo = data.offsets[key as usize] as usize;
                    let hi = data.offsets[key as usize + 1] as usize;
                    if !pianoroll.try_incremental_key_upload(
                        key,
                        &data.notes[lo..hi],
                        data.revisions[key as usize],
                    ) {
                        // 真错误（显存预算失败等）：数据不完整，必须回退全量，
                        // 不能提前标记完成（否则该 key 及其后所有 key 静默缺失）。
                        return Advance::Failed;
                    }
                    // 摘要层随音符同步增量（全量上传已建立各档）。
                    let mut ok = true;
                    for (level, (summary_notes, summary_offsets)) in
                        data.summaries.iter().enumerate()
                    {
                        let slo = summary_offsets[key as usize] as usize;
                        let shi = summary_offsets[key as usize + 1] as usize;
                        if !pianoroll.try_incremental_summary_key(
                            level,
                            key,
                            &summary_notes[slo..shi],
                        ) {
                            ok = false;
                            break;
                        }
                    }
                    if !ok {
                        // 摘要层缺失/写入失败：摘要数据会与音符数据脱节，
                        // 不能静默继续（渲染会用到过期摘要）。回退全量。
                        return Advance::Failed;
                    }
                    *next_key += 1;
                    n += 1;
                }
                if *next_key >= 128 {
                    return Advance::Done(*tv_hash);
                }
                return Advance::InProgress;
            }
        }
    }
}

/// GPU cull 上传所需的状态（含跨帧缓存的 revision/hash）。
pub struct GpuUploadState<'a> {
    pub pianoroll: &'a mut InstanceRenderer,
    pub midi: Option<&'a dyn NoteSource>,
    /// 与 `midi` 同源的 `Arc<YinModel>`，供后台重建线程 clone。
    pub midi_arc: Option<&'a Arc<YinModel>>,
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
    /// 跨帧：track 显隐后台重建状态机（None = 无进行中的重建）。
    pub rebuild: &'a mut Option<CullRebuild>,
}

/// 一帧上传判定所需的不可变上下文。
struct FrameCtx<'a> {
    midi: Option<&'a dyn NoteSource>,
    midi_arc: Option<&'a Arc<YinModel>>,
    revision: u64,
    note_revisions: &'a [u64; KEY_COUNT],
    lod_enabled: bool,
    track_visible: &'a [bool],
    hidden_notes: &'a HashSet<(u16, u32, u8)>,
    tv_hash: u64,
    hidden_hash: u64,
}

/// 跨帧上传追踪：统一收尾时写入的 4 个缓存字段。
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

/// 本帧应走的上传路径（纯逻辑判定，无 GPU）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UploadPath {
    /// cull 未 ready（初次启用/MIDI 刚加载）：强制同步全量。
    FirstFull,
    /// 仅 hidden_notes 变化：按受影响 key 增量重建。
    HiddenIncremental,
    /// revision 变化：按 dirty key 增量上传。
    RevisionIncremental,
    /// 仅 track_visible 变化：后台重建 + 分帧上传。
    TrackRebuild,
}

/// 数据变化判定（纯函数，便于无 GPU 测试）。
fn decide_upload_path(
    cull_was_ready: bool,
    revision: u64,
    hidden_hash: u64,
    last_revision_only: u64,
    last_hidden_hash: u64,
) -> UploadPath {
    if !cull_was_ready {
        UploadPath::FirstFull
    } else if hidden_hash != last_hidden_hash && revision == last_revision_only {
        UploadPath::HiddenIncremental
    } else if revision != last_revision_only {
        UploadPath::RevisionIncremental
    } else {
        UploadPath::TrackRebuild
    }
}

/// 本帧是否可跳过上传（纯函数）。cull 未 ready 时即使 note_key 命中初始
/// 值也绝不早退：`hash_bools([true]) == 1` 时单轨首帧
/// `note_key = revision(1) ^ 1 ^ 0 = 0`，0 == 0 碰撞会把「强制失效」
/// 抵消掉，导致首帧跳过全量上传而空屏。
fn can_skip_upload(cull_was_ready: bool, note_key_value: u64, last_cull_revision: u64) -> bool {
    cull_was_ready && note_key_value == last_cull_revision
}

/// Track 显隐 mask 同步：任何变化立即上传（~8KB 写入，让 cull shader
/// 立刻过滤隐藏轨道的音符）。mask 始终等于当前 track_visible，与
/// buffer 数据的「构建时 track_visible 过滤」双重过滤无害。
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
) {
    let (all_notes, offsets) = yinhe_wgpu::build_all_notes(midi_src, hidden_notes, track_visible);
    upload_all_with_summaries(pianoroll, &all_notes, &offsets, note_revisions, lod_enabled);
}

/// 对给定 key 逐个构建 + 增量上传（音符 + 摘要）。
/// 返回 false 表示需回退全量（任一 key 或摘要层缺失）。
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
        let key_notes = yinhe_wgpu::build_key_notes(midi_src, key, hidden_notes, track_visible);
        if !upload_key_with_summaries(
            pianoroll,
            key,
            &key_notes,
            note_revisions[key as usize],
            lod_enabled,
        ) {
            return false;
        }
    }
    true
}

/// `drive_rebuild` 对调用方的信号。
enum RebuildStep {
    /// 无 pending 或已丢弃/完成，继续正常路径。
    Continue,
    /// 本帧已处理完毕（重建推进中或已收尾），调用方直接返回。
    Finished,
}

/// 推进（或丢弃）进行中的后台重建。`Finished` 表示本帧已处理完毕。
fn drive_rebuild(
    pianoroll: &mut InstanceRenderer,
    rebuild: &mut Option<CullRebuild>,
    ctx: &FrameCtx<'_>,
    note_key_value: u64,
    tracking: &mut UploadTracking<'_>,
) -> RebuildStep {
    // track_visible 变化也必须丢弃：旧重建的数据基于旧 tv，继续上传
    // 会把 GPU 上「上次完整上传」的数据从 key 0 开始逐 key 覆盖成错误
    // 内容（表现为从下向上隐去），且完成后 note_key 可能仍等于
    // last_cull_revision 导致永不恢复。
    let Some(rb) = rebuild.as_mut() else {
        return RebuildStep::Continue;
    };
    let stale = ctx.revision != rb.revision()
        || ctx.hidden_hash != rb.hidden_hash()
        || ctx.tv_hash != rb.tv_hash();
    if stale {
        // 丢弃 pending（后台线程 send 失败自动退出），并强制失效
        // last_cull_revision：GPU 数据可能已被旧重建部分污染，必须让
        // 本帧落入正常路径重新评估（启动基于当前 tv 的重建）。
        *rebuild = None;
        *tracking.last_cull_revision = 0;
        return RebuildStep::Continue;
    }
    match advance_rebuild(rb, pianoroll) {
        Advance::InProgress => RebuildStep::Finished, // 还在重建，本帧不做其他上传
        Advance::Done(done_tv) => {
            *rebuild = None;
            if ctx.tv_hash == done_tv {
                // 重建期间 track_visible 未再变化：收尾。
                tracking.mark_uploaded(
                    note_key_value,
                    ctx.revision,
                    ctx.hidden_hash,
                    ctx.hidden_notes,
                );
                return RebuildStep::Finished;
            }
            // 重建数据基于旧 tv（期间切过轨）：GPU 已被旧 tv 数据
            // 替换，强制本帧重新评估（用新 tv 重启重建）。
            *tracking.last_cull_revision = 0;
            RebuildStep::Continue
        }
        Advance::Failed => {
            *rebuild = None;
            // 数据不完整：直接同步全量兜底（只清 last_cull_revision
            // 会再次落入 tv 变化分支启动重建，失败时形成无限重启）。
            if let Some(midi_src) = ctx.midi {
                full_upload(
                    pianoroll,
                    midi_src,
                    ctx.hidden_notes,
                    ctx.track_visible,
                    ctx.note_revisions,
                    ctx.lod_enabled,
                );
                tracking.mark_uploaded(
                    note_key_value,
                    ctx.revision,
                    ctx.hidden_hash,
                    ctx.hidden_notes,
                );
            } else {
                *tracking.last_cull_revision = 0;
            }
            RebuildStep::Finished
        }
    }
}

/// 执行 GPU cull buffer 上传（仅 `use_gpu_cull = true` 时调用）。
pub fn upload(state: GpuUploadState) {
    let GpuUploadState {
        pianoroll,
        midi,
        midi_arc,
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
        rebuild,
    } = state;

    let note_key_value =
        yinhe_wgpu::NoteBufferKey::from_hashes(revision, tv_hash, hidden_hash).value();
    let ctx = FrameCtx {
        midi,
        midi_arc,
        revision,
        note_revisions,
        lod_enabled,
        track_visible,
        hidden_notes,
        tv_hash,
        hidden_hash,
    };
    let mut tracking = UploadTracking {
        last_cull_revision,
        last_cull_revision_only,
        last_hidden_hash,
        last_hidden_keys,
    };

    // 1. Track 显隐 mask 同步：任何变化立即上传。
    sync_track_mask(pianoroll, track_visible, tv_hash, last_tv_hash);
    // 选中轨道 mask 同步（选中置顶；内部按集合 hash 去重，未变则跳过）。
    pianoroll.upload_track_selected(track_selected);

    // 2. 推进（或丢弃）进行中的后台重建。
    if matches!(
        drive_rebuild(pianoroll, rebuild, &ctx, note_key_value, &mut tracking),
        RebuildStep::Finished
    ) {
        return;
    }

    // If cull isn't ready yet (e.g. just enabled, or MIDI just loaded),
    // force a full upload by invalidating the last revision.
    let cull_was_ready = pianoroll.cull_ready();
    if !cull_was_ready {
        *tracking.last_cull_revision = 0;
    }
    if can_skip_upload(cull_was_ready, note_key_value, *tracking.last_cull_revision) {
        return;
    }

    let Some(midi_src) = ctx.midi else {
        tracking.mark_uploaded(note_key_value, revision, hidden_hash, hidden_notes);
        return;
    };

    match decide_upload_path(
        cull_was_ready,
        revision,
        hidden_hash,
        *tracking.last_cull_revision_only,
        *tracking.last_hidden_hash,
    ) {
        // First-time upload or MIDI just loaded: force full upload.
        UploadPath::FirstFull => {
            full_upload(
                pianoroll,
                midi_src,
                hidden_notes,
                track_visible,
                note_revisions,
                lod_enabled,
            );
        }
        UploadPath::HiddenIncremental => {
            // 受影响 key = 当前 hidden ∪ 上次 hidden 的 key 并集：并集外的
            // key 在两种 hidden 下的过滤输出逐字节相同，无需重建。
            // （拖拽按下/取消时 hidden 变化但 revision 不动，旧实现会同步
            // 全量重建——亿级音符下数百 ms 冻结；这里降到 O(受影响 key)。）
            let affected = mask_union(&hidden_key_mask(hidden_notes), tracking.last_hidden_keys);
            let keys = (0u8..=yinhe_types::MAX_KEY).filter(|&k| mask_contains(&affected, k));
            if !upload_dirty_keys(
                pianoroll,
                midi_src,
                hidden_notes,
                track_visible,
                note_revisions,
                lod_enabled,
                keys,
            ) {
                // Fallback: full upload (some key's buffer was never created).
                full_upload(
                    pianoroll,
                    midi_src,
                    hidden_notes,
                    track_visible,
                    note_revisions,
                    lod_enabled,
                );
            }
        }
        UploadPath::RevisionIncremental => {
            let uploaded = pianoroll.uploaded_key_revisions();
            // KEY_COUNT=256，不能用 `KEY_COUNT as u8`（会截断为 0 导致空范围）。
            let dirty_keys: Vec<u8> = (0u8..=yinhe_types::MAX_KEY)
                .filter(|&k| note_revisions[k as usize] != uploaded[k as usize])
                .collect();
            // dirty_keys 为空：revision bumped 但无 key revision 变化
            // （如仅 conductor 编辑）→ 只更新 tracking，不重传。
            if !dirty_keys.is_empty()
                && !upload_dirty_keys(
                    pianoroll,
                    midi_src,
                    hidden_notes,
                    track_visible,
                    note_revisions,
                    lod_enabled,
                    dirty_keys.into_iter(),
                )
            {
                // Fallback: full upload (some key's count changed).
                full_upload(
                    pianoroll,
                    midi_src,
                    hidden_notes,
                    track_visible,
                    note_revisions,
                    lod_enabled,
                );
            }
        }
        UploadPath::TrackRebuild => {
            let Some(model) = ctx.midi_arc else {
                // 无 Arc 句柄（理论上只有 midi 为 None 时）→ 同步全量兜底。
                full_upload(
                    pianoroll,
                    midi_src,
                    hidden_notes,
                    track_visible,
                    note_revisions,
                    lod_enabled,
                );
                return;
            };
            match start_rebuild(
                Arc::clone(model),
                hidden_notes.clone(),
                track_visible.to_vec(),
                *note_revisions,
                lod_enabled,
                revision,
                hidden_hash,
                tv_hash,
            ) {
                Some(rb) => {
                    *rebuild = Some(rb);
                    // 不更新 last_cull_revision：pending 完成时更新。
                    return;
                }
                // spawn 失败（栈内存不足等）：降级同步全量，不 panic。
                None => {
                    full_upload(
                        pianoroll,
                        midi_src,
                        hidden_notes,
                        track_visible,
                        note_revisions,
                        lod_enabled,
                    );
                }
            }
        }
    }

    tracking.mark_uploaded(note_key_value, revision, hidden_hash, hidden_notes);
}

/// hidden_notes 集合的 key 位图（bit k = key k 有 hidden 音符）。
/// 固定 4×u64 覆盖 KEY_COUNT 个 key，零堆分配。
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

/// bit k 是否置位。
fn mask_contains(mask: &HiddenKeyMask, key: u8) -> bool {
    let k = key as usize;
    mask[k / 64] & (1u64 << (k % 64)) != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;
    use yinhe_test_helpers::make_stress_model;

    /// 修订增量路径必须真正上传发生修订变化的 key。旧实现 0u8..KEY_COUNT as u8
    /// 在 KEY_COUNT=256 时截断为空范围，导致编辑后 GPU buffer 永不刷新。
    #[test]
    fn revision_incremental_uploads_dirty_key() {
        let Some((device, queue)) = (|| {
            let instance = wgpu::Instance::default();
            let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
            let (device, queue) =
                pollster::block_on(adapter.request_device(&Default::default())).ok()?;
            Some((device, queue))
        })() else {
            return;
        };
        let mut renderer = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        let model = Arc::new(make_stress_model(1, 1000));
        let mut note_revisions = model.note_revisions;
        let hidden = HashSet::new();
        let tv = vec![true];
        let mut last_cull_revision = 0u64;
        let mut last_cull_revision_only = 0u64;
        let mut last_hidden_hash = 0u64;
        let mut last_tv_hash = 0u64;
        let mut last_hidden_keys: HiddenKeyMask = [0; KEY_COUNT / 64];
        let mut rebuild: Option<CullRebuild> = None;

        let upload_frame = |renderer: &mut InstanceRenderer,
                            revision: u64,
                            note_revisions: &[u64; KEY_COUNT],
                            last_cull_revision: &mut u64,
                            last_cull_revision_only: &mut u64,
                            last_hidden_hash: &mut u64,
                            last_tv_hash: &mut u64,
                            last_hidden_keys: &mut HiddenKeyMask,
                            rebuild: &mut Option<CullRebuild>| {
            upload(GpuUploadState {
                pianoroll: renderer,
                midi: Some(model.as_ref() as &dyn NoteSource),
                midi_arc: Some(&model),
                revision,
                note_revisions,
                lod_enabled: false,
                track_visible: &tv,
                track_selected: &HashSet::new(),
                hidden_notes: &hidden,
                tv_hash: yinhe_wgpu::hash_bools(&tv),
                hidden_hash: yinhe_wgpu::hash_hidden(&hidden),
                last_cull_revision,
                last_cull_revision_only,
                last_hidden_hash,
                last_tv_hash,
                last_hidden_keys,
                rebuild,
            });
        };
        upload_frame(
            &mut renderer,
            1,
            &note_revisions,
            &mut last_cull_revision,
            &mut last_cull_revision_only,
            &mut last_hidden_hash,
            &mut last_tv_hash,
            &mut last_hidden_keys,
            &mut rebuild,
        );
        let key = 5u8;
        let initial_revision = note_revisions[key as usize];
        assert_eq!(
            renderer.uploaded_key_revisions()[key as usize],
            initial_revision
        );

        note_revisions[key as usize] = initial_revision + 1;
        upload_frame(
            &mut renderer,
            2,
            &note_revisions,
            &mut last_cull_revision,
            &mut last_cull_revision_only,
            &mut last_hidden_hash,
            &mut last_tv_hash,
            &mut last_hidden_keys,
            &mut rebuild,
        );
        assert_eq!(
            renderer.uploaded_key_revisions()[key as usize],
            initial_revision + 1,
            "修订号变化的 key 必须被增量上传并更新已上传修订"
        );
    }

    /// 纯决策：路径选择覆盖全部条件组合（不依赖 GPU adapter）。
    #[test]
    fn decide_upload_path_covers_all_transitions() {
        // cull 未 ready（首帧/MIDI 刚加载）→ 强制全量。
        assert_eq!(decide_upload_path(false, 5, 7, 5, 7), UploadPath::FirstFull);
        // 仅 hidden 变化 → hidden 增量。
        assert_eq!(
            decide_upload_path(true, 5, 8, 5, 7),
            UploadPath::HiddenIncremental
        );
        // revision 变化 → revision 增量（hidden 同时变化也优先此路径）。
        assert_eq!(
            decide_upload_path(true, 6, 7, 5, 7),
            UploadPath::RevisionIncremental
        );
        assert_eq!(
            decide_upload_path(true, 6, 8, 5, 7),
            UploadPath::RevisionIncremental
        );
        // revision/hidden 都不变（仅 track_visible 变）→ 后台重建。
        assert_eq!(
            decide_upload_path(true, 5, 7, 5, 7),
            UploadPath::TrackRebuild
        );
    }

    /// 纯决策：note_key 早退条件（含 cull 未 ready 的 0 碰撞回归）。
    #[test]
    fn can_skip_upload_requires_cull_ready() {
        assert!(can_skip_upload(true, 123, 123));
        assert!(!can_skip_upload(true, 124, 123));
        // hash_bools([true]) == 1 时单轨首帧 note_key 可能为 0，与初始
        // last_cull_revision 碰撞：cull 未 ready 时绝不早退。
        assert!(!can_skip_upload(false, 0, 0));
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
        assert_eq!(
            yinhe_wgpu::NoteBufferKey::from_hashes(42, tv_hash, hidden_hash).value(),
            yinhe_wgpu::NoteBufferKey::new(42, &tv, &hidden).value()
        );
    }

    /// Headless GPU renderer for state-machine integration tests.
    /// Returns None when no adapter is available (e.g. CI without a GPU).
    fn headless_renderer() -> Option<InstanceRenderer> {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).ok()?;
        Some(InstanceRenderer::new(
            device,
            queue,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        ))
    }

    /// 渲染一帧并统计非空像素数（有无音符的粗略判断）。
    /// 返回 (蓝像素, 红像素)——track 0 蓝色、track 1 红色，用于区分显示内容。
    fn render_pixel_count(
        renderer: &mut InstanceRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        view: &wgpu::TextureView,
        pw: u32,
        ph: u32,
    ) -> (u64, u64) {
        // 与真实 UI 一致：先构建 uniforms（PR 视口）再渲染。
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
                scroll_y: 2000.0, // 让 key 0..28 进入视口（音符分布在 key 0..61）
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
        let track_colors: [[f32; 4]; 2] = [[0.2, 0.7, 1.0, 1.0], [0.9, 0.3, 0.3, 1.0]];
        let job = yinhe_wgpu::build_render_job(
            pw,
            ph,
            &view_data,
            &yinhe_core::Selection::default(),
            &track_colors,
            0.0,
            false,
            0,
        );
        renderer.upload_uniforms(job.uniforms);
        renderer.upload_track_colors(&job.track_colors);
        renderer.upload_selection(&job.selection);

        let mut enc = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc, view, pw, ph);
        queue.submit([enc.finish()]);

        let bytes_per_row = pw * 4;
        let aligned_row = bytes_per_row.div_ceil(256) * 256;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("px"),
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
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done2 = done.clone();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| {
            done2.store(true, Ordering::SeqCst);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll failed");
        assert!(done.load(Ordering::SeqCst));
        let mapped = buffer.slice(..).get_mapped_range().expect("readback map");
        let mut blue = 0u64;
        let mut red = 0u64;
        for row in 0..ph {
            let start = (row as usize) * aligned_row as usize;
            let row_data = &mapped[start..start + bytes_per_row as usize];
            for p in row_data.as_chunks::<4>().0 {
                if p[0] > 8 || p[1] > 8 || p[2] > 8 {
                    if p[2] > p[0] {
                        blue += 1; // track 0 蓝色（B 通道大）
                    } else {
                        red += 1; // track 1 红色（R 通道大）
                    }
                }
            }
        }
        drop(mapped);
        buffer.unmap();
        (blue, red)
    }

    /// 切轨流程回归（「从下向上隐去」bug）：切轨后旧轨道数据必须立即被
    /// mask 过滤（中间态显示空而非旧数据逐 key 消失），后台重建完成后
    /// 新轨道数据恢复显示。
    #[test]
    fn track_switch_rebuild_masks_old_track_immediately() {
        let Some((device, queue)) = (|| {
            let instance = wgpu::Instance::default();
            let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
            let (device, queue) =
                pollster::block_on(adapter.request_device(&Default::default())).ok()?;
            Some((device, queue))
        })() else {
            return;
        };
        let mut renderer = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        let pw = 800u32;
        let ph = 600u32;
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("switch_target"),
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
        let target_view = target.create_view(&Default::default());

        // 双轨模型：track 0 与 track 1 各有 1000 音符（key = n % 128）。
        let model = Arc::new(make_stress_model(2, 1000));
        let hidden = HashSet::new();
        let note_revisions = model.note_revisions;

        let mut last_cull_revision = 0u64;
        let mut last_cull_revision_only = 0u64;
        let mut last_hidden_hash = 0u64;
        let mut last_tv_hash = 0u64;
        let mut last_hidden_keys: HiddenKeyMask = [0; KEY_COUNT / 64];
        let mut rebuild: Option<CullRebuild> = None;

        // 首帧：只显示 track 0（模拟打开 Master 轨）。
        let tv0 = vec![true, false];
        upload(GpuUploadState {
            pianoroll: &mut renderer,
            midi: Some(model.as_ref() as &dyn NoteSource),
            midi_arc: Some(&model),
            revision: 1,
            note_revisions: &note_revisions,
            lod_enabled: true,
            track_visible: &tv0,
            track_selected: &HashSet::new(),
            hidden_notes: &hidden,
            tv_hash: yinhe_wgpu::hash_bools(&tv0),
            hidden_hash: yinhe_wgpu::hash_hidden(&hidden),
            last_cull_revision: &mut last_cull_revision,
            last_cull_revision_only: &mut last_cull_revision_only,
            last_hidden_hash: &mut last_hidden_hash,
            last_tv_hash: &mut last_tv_hash,
            last_hidden_keys: &mut last_hidden_keys,
            rebuild: &mut rebuild,
        });
        let px0 = render_pixel_count(
            &mut renderer,
            &device,
            &queue,
            &target,
            &target_view,
            pw,
            ph,
        );
        assert!(
            px0.0 > 0 && px0.1 == 0,
            "首次加载应显示 track 0 音符: {px0:?}"
        );

        // 切轨：只显示 track 1 → 旧数据（track 0）必须立即被 mask 过滤。
        let tv1 = vec![false, true];
        upload(GpuUploadState {
            pianoroll: &mut renderer,
            midi: Some(model.as_ref() as &dyn NoteSource),
            midi_arc: Some(&model),
            revision: 1,
            note_revisions: &note_revisions,
            lod_enabled: true,
            track_visible: &tv1,
            track_selected: &HashSet::new(),
            hidden_notes: &hidden,
            tv_hash: yinhe_wgpu::hash_bools(&tv1),
            hidden_hash: yinhe_wgpu::hash_hidden(&hidden),
            last_cull_revision: &mut last_cull_revision,
            last_cull_revision_only: &mut last_cull_revision_only,
            last_hidden_hash: &mut last_hidden_hash,
            last_tv_hash: &mut last_tv_hash,
            last_hidden_keys: &mut last_hidden_keys,
            rebuild: &mut rebuild,
        });
        let px1 = render_pixel_count(
            &mut renderer,
            &device,
            &queue,
            &target,
            &target_view,
            pw,
            ph,
        );
        assert_eq!(
            px1,
            (0, 0),
            "切轨后旧轨道数据必须立即被 mask 过滤（而不是逐 key 隐去）: {px1:?}"
        );

        // 只在真正进入分帧上传后计帧。紧凑循环可能先于后台线程连跑四次，
        // 此时旧轨已被遮住，新轨还没有数据，无法检验中途切回。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let waiting_for_build = |rebuild: &Option<CullRebuild>| {
            if matches!(rebuild, Some(CullRebuild::Building { .. })) {
                assert!(std::time::Instant::now() < deadline, "切轨后台重建超时");
                std::thread::yield_now();
                return true;
            }
            false
        };
        let mut uploaded_frames = 0;
        while uploaded_frames < 4 {
            upload(GpuUploadState {
                pianoroll: &mut renderer,
                midi: Some(model.as_ref() as &dyn NoteSource),
                midi_arc: Some(&model),
                revision: 1,
                note_revisions: &note_revisions,
                lod_enabled: true,
                track_visible: &tv1,
                track_selected: &HashSet::new(),
                hidden_notes: &hidden,
                tv_hash: yinhe_wgpu::hash_bools(&tv1),
                hidden_hash: yinhe_wgpu::hash_hidden(&hidden),
                last_cull_revision: &mut last_cull_revision,
                last_cull_revision_only: &mut last_cull_revision_only,
                last_hidden_hash: &mut last_hidden_hash,
                last_tv_hash: &mut last_tv_hash,
                last_hidden_keys: &mut last_hidden_keys,
                rebuild: &mut rebuild,
            });
            assert!(rebuild.is_some(), "应在分帧上传中途切回原轨");
            if !waiting_for_build(&rebuild) {
                uploaded_frames += 1;
            }
        }
        let mid = render_pixel_count(
            &mut renderer,
            &device,
            &queue,
            &target,
            &target_view,
            pw,
            ph,
        );
        assert!(mid.1 > 0, "track 1 数据应已部分显示: {mid:?}");

        // 快速切回 track 0（重建 A 尚未完成）：「从下向上隐去」bug 复现点。
        // 修复前：pending 重建 A 继续上传 track 1 数据 → 红色像素扩散；
        // 修复后：pending 被丢弃（tv 变化），重建 B 上传 track 0 → 红色递减。
        let tv0b = vec![true, false];
        upload(GpuUploadState {
            pianoroll: &mut renderer,
            midi: Some(model.as_ref() as &dyn NoteSource),
            midi_arc: Some(&model),
            revision: 1,
            note_revisions: &note_revisions,
            lod_enabled: true,
            track_visible: &tv0b,
            track_selected: &HashSet::new(),
            hidden_notes: &hidden,
            tv_hash: yinhe_wgpu::hash_bools(&tv0b),
            hidden_hash: yinhe_wgpu::hash_hidden(&hidden),
            last_cull_revision: &mut last_cull_revision,
            last_cull_revision_only: &mut last_cull_revision_only,
            last_hidden_hash: &mut last_hidden_hash,
            last_tv_hash: &mut last_tv_hash,
            last_hidden_keys: &mut last_hidden_keys,
            rebuild: &mut rebuild,
        });
        let mut reds = Vec::new();
        for _ in 0..4 {
            upload(GpuUploadState {
                pianoroll: &mut renderer,
                midi: Some(model.as_ref() as &dyn NoteSource),
                midi_arc: Some(&model),
                revision: 1,
                note_revisions: &note_revisions,
                lod_enabled: true,
                track_visible: &tv0b,
                track_selected: &HashSet::new(),
                hidden_notes: &hidden,
                tv_hash: yinhe_wgpu::hash_bools(&tv0b),
                hidden_hash: yinhe_wgpu::hash_hidden(&hidden),
                last_cull_revision: &mut last_cull_revision,
                last_cull_revision_only: &mut last_cull_revision_only,
                last_hidden_hash: &mut last_hidden_hash,
                last_tv_hash: &mut last_tv_hash,
                last_hidden_keys: &mut last_hidden_keys,
                rebuild: &mut rebuild,
            });
            reds.push(
                render_pixel_count(
                    &mut renderer,
                    &device,
                    &queue,
                    &target,
                    &target_view,
                    pw,
                    ph,
                )
                .1,
            );
        }
        assert!(
            reds.windows(2).all(|w| w[1] <= w[0] + 2),
            "切回后 track 1 数据不得继续扩散（从下向上隐去 bug）: {reds:?}"
        );

        // 推进后台重建直到完成（每帧 upload 一次，模拟真实帧循环）。
        let mut guard = 0u32;
        while rebuild.is_some() {
            upload(GpuUploadState {
                pianoroll: &mut renderer,
                midi: Some(model.as_ref() as &dyn NoteSource),
                midi_arc: Some(&model),
                revision: 1,
                note_revisions: &note_revisions,
                lod_enabled: true,
                track_visible: &tv0b,
                track_selected: &HashSet::new(),
                hidden_notes: &hidden,
                tv_hash: yinhe_wgpu::hash_bools(&tv0b),
                hidden_hash: yinhe_wgpu::hash_hidden(&hidden),
                last_cull_revision: &mut last_cull_revision,
                last_cull_revision_only: &mut last_cull_revision_only,
                last_hidden_hash: &mut last_hidden_hash,
                last_tv_hash: &mut last_tv_hash,
                last_hidden_keys: &mut last_hidden_keys,
                rebuild: &mut rebuild,
            });
            if !waiting_for_build(&rebuild) {
                guard += 1;
                assert!(guard < 100, "分帧上传未在 100 帧内完成");
            }
        }
        // 重建完成后：track 0 数据全部上传 → 显示恢复。
        let px2 = render_pixel_count(
            &mut renderer,
            &device,
            &queue,
            &target,
            &target_view,
            pw,
            ph,
        );
        assert!(
            px2.0 > 0 && px2.1 == 0,
            "重建完成后应显示 track 0 音符: {px2:?}"
        );
    }

    /// 后台构建产物必须与同步全量构建一致（含 track_visible 过滤），
    /// 否则分帧上传会写进错误的数据。
    #[test]
    fn rebuild_build_matches_sync_build() {
        let model = Arc::new(make_stress_model(4, 2000));
        let hidden = HashSet::new();
        let tv = vec![true, false, true, true]; // 隐藏轨道 1
        let mut revisions = [0u64; KEY_COUNT];
        for (i, r) in revisions.iter_mut().enumerate() {
            *r = i as u64 + 1;
        }

        let (sync_notes, sync_offsets) = yinhe_wgpu::build_all_notes(model.as_ref(), &hidden, &tv);
        let mut rb = start_rebuild(model, hidden, tv, revisions, true, 42, 7, 9)
            .expect("测试环境 spawn 重建线程不应失败");
        let result = match &mut rb {
            CullRebuild::Building { rx, .. } => match rx.recv() {
                Ok(r) => r,
                Err(_) => panic!("rebuild thread send failed"),
            },
            _ => panic!("unexpected variant"),
        };
        assert_eq!(result.notes, sync_notes);
        assert_eq!(result.offsets, sync_offsets);
        assert_eq!(result.revisions, revisions);
        assert_eq!(
            result.summaries.len(),
            yinhe_wgpu::SUMMARY_BLOCK_TICKS.len(),
            "后台构建必须产出全部摘要档位"
        );
    }

    /// 完整状态机：Building → 分帧上传（每帧 KEYS_PER_FRAME 个 key）→ Done，
    /// 最终所有 key 的 uploaded_key_revisions 都推进到构建时的值。
    #[test]
    fn rebuild_upload_state_machine_roundtrip() {
        let Some(mut renderer) = headless_renderer() else {
            return;
        };
        let model = Arc::new(make_stress_model(4, 2000));
        let hidden = HashSet::new();
        let tv = vec![true, false, true, true];
        let mut revisions = [0u64; KEY_COUNT];
        for (i, r) in revisions.iter_mut().enumerate() {
            *r = i as u64 + 1;
        }

        // 首帧全量上传（模拟初次加载：128 个 key 都有 GPU buffer + 摘要层）。
        let (all_notes, offsets) = yinhe_wgpu::build_all_notes(model.as_ref(), &hidden, &tv);
        upload_all_with_summaries(&mut renderer, &all_notes, &offsets, &revisions, true);

        // 模拟 track_visible 变化 → 启动后台重建（tv_hash = 99）。
        let tv2 = vec![true, true, true, true];
        let mut rb = start_rebuild(model, hidden, tv2, revisions, true, 42, 7, 99)
            .expect("测试环境 spawn 重建线程不应失败");

        let mut guard = 0u32;
        let done_tv = loop {
            match advance_rebuild(&mut rb, &mut renderer) {
                Advance::Done(tv) => break tv,
                Advance::Failed => panic!("rebuild failed"),
                Advance::InProgress => {
                    guard += 1;
                    assert!(guard < 10_000, "状态机推进 10000 次仍未完成");
                    std::thread::yield_now();
                }
            }
        };
        assert_eq!(done_tv, 99);
        // 所有 key 都已按构建时数据重新上传。
        assert_eq!(*renderer.uploaded_key_revisions(), revisions);
    }

    /// hidden 变化（拖拽按下/取消）走按 key 增量重建：受影响 key 的音符
    /// 立即隐藏、取消后逐像素恢复（与首帧全量上传一致）；未受影响 key 的
    /// GPU 数据保持不变（否则恢复帧不会逐像素相等）。
    #[test]
    fn hidden_change_incremental_rebuild() {
        let Some((device, queue)) = (|| {
            let instance = wgpu::Instance::default();
            let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
            let (device, queue) =
                pollster::block_on(adapter.request_device(&Default::default())).ok()?;
            Some((device, queue))
        })() else {
            return;
        };
        let mut renderer = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        let pw = 800u32;
        let ph = 600u32;
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hidden_target"),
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
        let target_view = target.create_view(&Default::default());

        // 单轨模型：key = n % 128，start_tick = n * 120。视口显示 key 0..27，
        // key 10 在视口内（8 个音符）。
        let model = Arc::new(make_stress_model(1, 1000));
        let note_revisions = model.note_revisions;
        let tv = vec![true];

        let mut last_cull_revision = 0u64;
        let mut last_cull_revision_only = 0u64;
        let mut last_hidden_hash = 0u64;
        let mut last_tv_hash = 0u64;
        let mut last_hidden_keys: HiddenKeyMask = [0; KEY_COUNT / 64];
        let mut rebuild: Option<CullRebuild> = None;

        // 首帧：hidden 为空 → 全量上传，全部音符可见。
        let empty = HashSet::new();
        upload(GpuUploadState {
            pianoroll: &mut renderer,
            midi: Some(model.as_ref() as &dyn NoteSource),
            midi_arc: Some(&model),
            revision: 1,
            note_revisions: &note_revisions,
            lod_enabled: true,
            track_visible: &tv,
            track_selected: &HashSet::new(),
            hidden_notes: &empty,
            tv_hash: yinhe_wgpu::hash_bools(&tv),
            hidden_hash: yinhe_wgpu::hash_hidden(&empty),
            last_cull_revision: &mut last_cull_revision,
            last_cull_revision_only: &mut last_cull_revision_only,
            last_hidden_hash: &mut last_hidden_hash,
            last_tv_hash: &mut last_tv_hash,
            last_hidden_keys: &mut last_hidden_keys,
            rebuild: &mut rebuild,
        });
        let px0 = render_pixel_count(
            &mut renderer,
            &device,
            &queue,
            &target,
            &target_view,
            pw,
            ph,
        );
        assert!(px0.0 > 0, "首帧应显示音符: {px0:?}");

        // 按下帧：hidden key 10 的全部音符（拖拽开始，revision 不动）→
        // 增量重建 key 10，其余 key 不动。
        let mut hidden = HashSet::new();
        for n in (0..1000u32).filter(|n| n % 128 == 10) {
            hidden.insert((0, n * 120, 10));
        }
        upload(GpuUploadState {
            pianoroll: &mut renderer,
            midi: Some(model.as_ref() as &dyn NoteSource),
            midi_arc: Some(&model),
            revision: 1,
            note_revisions: &note_revisions,
            lod_enabled: true,
            track_visible: &tv,
            track_selected: &HashSet::new(),
            hidden_notes: &hidden,
            tv_hash: yinhe_wgpu::hash_bools(&tv),
            hidden_hash: yinhe_wgpu::hash_hidden(&hidden),
            last_cull_revision: &mut last_cull_revision,
            last_cull_revision_only: &mut last_cull_revision_only,
            last_hidden_hash: &mut last_hidden_hash,
            last_tv_hash: &mut last_tv_hash,
            last_hidden_keys: &mut last_hidden_keys,
            rebuild: &mut rebuild,
        });
        let px1 = render_pixel_count(
            &mut renderer,
            &device,
            &queue,
            &target,
            &target_view,
            pw,
            ph,
        );
        assert!(
            px1.0 < px0.0,
            "hidden 的音符应从显示中消失: {px1:?} vs {px0:?}"
        );

        // 取消帧：hidden 清空（拖拽取消，revision 不动）→ 受影响 key 恢复，
        // 与首帧全量上传逐像素一致（cull 输出顺序确定）。
        upload(GpuUploadState {
            pianoroll: &mut renderer,
            midi: Some(model.as_ref() as &dyn NoteSource),
            midi_arc: Some(&model),
            revision: 1,
            note_revisions: &note_revisions,
            lod_enabled: true,
            track_visible: &tv,
            track_selected: &HashSet::new(),
            hidden_notes: &empty,
            tv_hash: yinhe_wgpu::hash_bools(&tv),
            hidden_hash: yinhe_wgpu::hash_hidden(&empty),
            last_cull_revision: &mut last_cull_revision,
            last_cull_revision_only: &mut last_cull_revision_only,
            last_hidden_hash: &mut last_hidden_hash,
            last_tv_hash: &mut last_tv_hash,
            last_hidden_keys: &mut last_hidden_keys,
            rebuild: &mut rebuild,
        });
        let px2 = render_pixel_count(
            &mut renderer,
            &device,
            &queue,
            &target,
            &target_view,
            pw,
            ph,
        );
        assert_eq!(
            px2, px0,
            "取消拖拽后应逐像素恢复（增量重建遗漏 key 会暴露在这里）: {px2:?}"
        );
    }

    /// 受影响 key（当前 hidden ∪ 上次 hidden 的 key 并集）的增量重建结果
    /// 与全量构建逐 key 一致；并集外 key 的重建结果与无 hidden 时不变。
    #[test]
    fn affected_key_rebuild_matches_full_build() {
        let model = Arc::new(make_stress_model(2, 500));
        let tv = vec![true, true];
        let hidden: HashSet<(u16, u32, u8)> = [(0, 120, 1), (1, 600, 5), (0, 840, 7)]
            .into_iter()
            .collect();

        // hidden 的 key 位图 = {1, 5, 7}。
        let mut expect = [0u64; KEY_COUNT / 64];
        expect[0] |= (1u64 << 1) | (1u64 << 5) | (1u64 << 7);
        assert_eq!(hidden_key_mask(&hidden), expect);

        let (full, offsets) = yinhe_wgpu::build_all_notes(model.as_ref(), &hidden, &tv);
        for &key in &[1u8, 5, 7] {
            let key_notes = yinhe_wgpu::build_key_notes(model.as_ref(), key, &hidden, &tv);
            let start = offsets[key as usize] as usize;
            let end = offsets[key as usize + 1] as usize;
            assert_eq!(
                key_notes,
                full[start..end],
                "受影响 key {key} 的增量重建必须与全量构建一致"
            );
        }

        // 并集外 key：hidden 在其中的投影为空，重建结果与无 hidden 时逐字节相同。
        let (full_empty, offsets_empty) =
            yinhe_wgpu::build_all_notes(model.as_ref(), &HashSet::new(), &tv);
        let key_notes = yinhe_wgpu::build_key_notes(model.as_ref(), 100, &hidden, &tv);
        let start = offsets_empty[100] as usize;
        let end = offsets_empty[101] as usize;
        assert_eq!(key_notes, full_empty[start..end]);
    }

    /// 回归：从「仅主轨」切回「全部轨道」时，主轨无音符的 key（其 GPU
    /// buffer 在仅主轨数据下被清空）必须恢复显示。
    ///
    /// 旧实现：重建分帧上传对「无 buffer 的 key」判定增量失败并提前标记
    /// 完成，导致切回全部轨道后这些 key 及其后所有 key 永不恢复
    /// （用户现象：切换显示其他音轨后靠下的 key 消失，CPU 路径正常）。
    #[test]
    fn switch_back_to_all_tracks_restores_cleared_keys() {
        use yinhe_core::{ConductorData, NoteEvent, ProjectMeta, TrackData, YinModel};
        let Some((device, queue)) = (|| {
            let instance = wgpu::Instance::default();
            let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
            let (device, queue) =
                pollster::block_on(adapter.request_device(&Default::default())).ok()?;
            Some((device, queue))
        })() else {
            return;
        };
        let mut renderer = InstanceRenderer::new(
            device.clone(),
            queue.clone(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        let pw = 800u32;
        let ph = 600u32;
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("switch_back_target"),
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
        let target_view = target.create_view(&Default::default());

        // track 0（主轨）只有 key 20；track 1 占低音 key 0/1。
        // 切「仅主轨」后 key 0/1 变空并被清 buffer；切回时必须恢复。
        let note = |tick: u32, key: u8| NoteEvent {
            id: tick,
            start_tick: tick,
            end_tick: tick + 100,
            key,
            velocity: 80,
        };
        let tracks = vec![
            Arc::new(TrackData::new(0, 0)),
            Arc::new(TrackData::new(0, 1)),
        ];
        let mut model = YinModel {
            conductor: Arc::new(ConductorData::default()),
            tracks,
            meta: ProjectMeta {
                ppq: 480,
                ..ProjectMeta::default()
            },
            ..Default::default()
        };
        model.load_track_notes(vec![vec![note(0, 20)], vec![note(0, 0), note(200, 1)]]);
        model.rebuild();
        let model = Arc::new(model);
        let hidden = HashSet::new();
        let note_revisions = model.note_revisions;

        let mut last_cull_revision = 0u64;
        let mut last_cull_revision_only = 0u64;
        let mut last_hidden_hash = 0u64;
        let mut last_tv_hash = 0u64;
        let mut last_hidden_keys: HiddenKeyMask = [0; KEY_COUNT / 64];
        let mut rebuild: Option<CullRebuild> = None;

        // 多帧推进（重建分帧上传 + 收尾）。
        let feed = |tv: &[bool],
                    renderer: &mut InstanceRenderer,
                    last_cull_revision: &mut u64,
                    last_cull_revision_only: &mut u64,
                    last_hidden_hash: &mut u64,
                    last_tv_hash: &mut u64,
                    last_hidden_keys: &mut HiddenKeyMask,
                    rebuild: &mut Option<CullRebuild>| {
            for _ in 0..100 {
                upload(GpuUploadState {
                    pianoroll: renderer,
                    midi: Some(model.as_ref() as &dyn NoteSource),
                    midi_arc: Some(&model),
                    revision: 1,
                    note_revisions: &note_revisions,
                    lod_enabled: true,
                    track_visible: tv,
                    track_selected: &HashSet::new(),
                    hidden_notes: &hidden,
                    tv_hash: yinhe_wgpu::hash_bools(tv),
                    hidden_hash: yinhe_wgpu::hash_hidden(&hidden),
                    last_cull_revision,
                    last_cull_revision_only,
                    last_hidden_hash,
                    last_tv_hash,
                    last_hidden_keys,
                    rebuild,
                });
                // 模拟真实帧间隔：给后台重建线程完成构建的机会
                // （紧凑循环会让 Building 一直 InProgress，测不出上传路径）。
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        };

        feed(
            &[true, true],
            &mut renderer,
            &mut last_cull_revision,
            &mut last_cull_revision_only,
            &mut last_hidden_hash,
            &mut last_tv_hash,
            &mut last_hidden_keys,
            &mut rebuild,
        );
        let (_, red0) = render_pixel_count(
            &mut renderer,
            &device,
            &queue,
            &target,
            &target_view,
            pw,
            ph,
        );
        assert!(red0 > 0, "初始 track1 的低音音符应可见: {red0}");

        // 仅主轨：key 0/1 被过滤为空。
        feed(
            &[true, false],
            &mut renderer,
            &mut last_cull_revision,
            &mut last_cull_revision_only,
            &mut last_hidden_hash,
            &mut last_tv_hash,
            &mut last_hidden_keys,
            &mut rebuild,
        );
        let (_, red1) = render_pixel_count(
            &mut renderer,
            &device,
            &queue,
            &target,
            &target_view,
            pw,
            ph,
        );
        assert_eq!(red1, 0, "仅主轨时 track1 不应可见");
        // 切回全轨：低音区必须恢复。
        feed(
            &[true, true],
            &mut renderer,
            &mut last_cull_revision,
            &mut last_cull_revision_only,
            &mut last_hidden_hash,
            &mut last_tv_hash,
            &mut last_hidden_keys,
            &mut rebuild,
        );
        let (blue2, red2) = render_pixel_count(
            &mut renderer,
            &device,
            &queue,
            &target,
            &target_view,
            pw,
            ph,
        );
        assert!(blue2 > 0, "主轨音符应始终可见: {blue2}");
        assert!(
            red2 > 0,
            "切回全部轨道后低音区 track1 音符必须恢复（低音区永久空白 bug）: {red2}"
        );
    }
}
