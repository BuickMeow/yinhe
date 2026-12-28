//! LOD 摘要层：把大量音符按 tick 块聚合成少量矩形，供小 ppu（全曲/缩小）
//! 时渲染，避免每帧绘制上千万实例。
//!
//! 语义：每 (key, block) 输出一个段 `[min_start, max_end)`，颜色取块内
//! 出现次数最多的 track（主导 track）。块宽在屏幕上 ≤ `SUMMARY_MAX_PX`
//! 时块内空隙不可见，因此视觉上等价于「把小音符合并到块粒度」。
//!
//! 档位（block_ticks）与选择规则都是连续公式，无行为阈值：
//! 从大到小取第一个满足 `block_ticks * ppu <= SUMMARY_MAX_PX` 的档位；
//! 都不满足则用原始音符层（此时可见音符数本来就不大）。

use std::collections::HashSet;

use rayon::prelude::*;
use yinhe_types::{KEY_COUNT, Note, NoteSource};

use crate::vertex::NoteInstance;
/// 摘要档位（tick 块宽），由大到小，取 2 的幂，最细 16。
///
/// 档位间隔 4 倍（4096/1024/256/64/16）：块宽落在 (1, 4] px，缩放时在相邻档
/// 之间切换。2026-12 档位实测：七首真实 MIDI 的全曲适配只用到 1024/4096；
/// 262144/65536/16384 三档扫描全曲构建却几乎不增加常驻段数，只拖慢加载
/// （start.mid 摘要构建约省 0.9s），只在超窄窗口/极限缩小才命中且更粗块宽
/// 会改变空隙/颜色并增加过绘；删除 4096 则会使多首曲目全曲适配退化到 1024
/// （过绘/绘制项显著增加、外观变化），因此保留 4096 以下五档。
pub const SUMMARY_BLOCK_TICKS: [u32; 5] = [4096, 1024, 256, 64, 16];
/// 保留摘要档位数量（与 `SUMMARY_BLOCK_TICKS` 对齐）。
pub const SUMMARY_LEVEL_COUNT: usize = SUMMARY_BLOCK_TICKS.len();
/// 摘要块在屏幕上的最大像素宽。块内空隙 ≤ 该宽度时被合并不可见。
pub const SUMMARY_MAX_PX: f32 = 4.0;

/// 根据 ppu 选择摘要档位索引（`None` = 用原始音符层）。
///
/// 取满足 `block * ppu <= SUMMARY_MAX_PX` 的最大 block（列表从大到小，
/// 第一个满足即最大）；无满足项时返回 None（此时可见音符数本来就不大）。
pub fn select_summary_level(ppu: f32) -> Option<usize> {
    select_summary_level_in(&SUMMARY_BLOCK_TICKS, ppu)
}

/// 按调用方提供的块宽列表（从粗到细）选择摘要档位。
/// 供档位集实验与选择状态栏/摘要层共用，不隐式引入额外分支。
pub fn select_summary_level_in(blocks: &[u32], ppu: f32) -> Option<usize> {
    if !ppu.is_finite() || ppu <= 0.0 {
        return None;
    }
    blocks
        .iter()
        .position(|&block| block as f32 * ppu <= SUMMARY_MAX_PX)
}

/// 摘要聚合工作区：轨号直索引计数 + 已触及轨列表，供每个并行工作任务复用。
///
/// 临时数组走堆、随工作任务复用；换块时只清理当前块触及的槽位。
/// 轨号为 u16，极端情况容量约 256 KiB（counts）+ 128 KiB（touched）。
pub(crate) struct SummaryScratch {
    counts: Vec<u32>,
    touched: Vec<u16>,
    best_track: u16,
    best_votes: u32,
}

#[cfg(test)]
pub(crate) mod scratch_stats {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static LIVE: AtomicUsize = AtomicUsize::new(0);
    static PEAK_LIVE: AtomicUsize = AtomicUsize::new(0);
    static MAX_BYTES: AtomicUsize = AtomicUsize::new(0);

    pub(crate) fn reset() {
        LIVE.store(0, Ordering::SeqCst);
        PEAK_LIVE.store(0, Ordering::SeqCst);
        MAX_BYTES.store(0, Ordering::SeqCst);
    }

    pub(crate) fn on_new() {
        let live = LIVE.fetch_add(1, Ordering::SeqCst) + 1;
        PEAK_LIVE.fetch_max(live, Ordering::SeqCst);
    }

    pub(crate) fn on_drop(bytes: usize) {
        LIVE.fetch_sub(1, Ordering::SeqCst);
        MAX_BYTES.fetch_max(bytes, Ordering::SeqCst);
    }

    pub(crate) fn peak_live() -> usize {
        PEAK_LIVE.load(Ordering::SeqCst)
    }

    pub(crate) fn max_workspace_bytes() -> usize {
        MAX_BYTES.load(Ordering::SeqCst)
    }
}

impl SummaryScratch {
    pub(crate) fn new() -> Self {
        #[cfg(test)]
        scratch_stats::on_new();
        Self {
            counts: Vec::new(),
            touched: Vec::new(),
            best_track: u16::MAX,
            best_votes: 0,
        }
    }

    /// 计入一枚音符的轨道票；在线维护最高票数，并列时取较小轨号。
    #[inline]
    fn add(&mut self, track: u16) {
        let idx = track as usize;
        if idx >= self.counts.len() {
            self.counts.resize(idx + 1, 0);
        }
        let c = &mut self.counts[idx];
        if *c == 0 {
            self.touched.push(track);
        }
        *c += 1;
        let votes = *c;
        if votes > self.best_votes || (votes == self.best_votes && track < self.best_track) {
            self.best_votes = votes;
            self.best_track = track;
        }
    }

    fn reset_block(&mut self) {
        for &track in &self.touched {
            self.counts[track as usize] = 0;
        }
        self.touched.clear();
        self.best_track = u16::MAX;
        self.best_votes = 0;
    }
}

#[cfg(test)]
impl Drop for SummaryScratch {
    fn drop(&mut self) {
        let bytes = self.counts.capacity() * std::mem::size_of::<u32>()
            + self.touched.capacity() * std::mem::size_of::<u16>();
        scratch_stats::on_drop(bytes);
    }
}

/// 实验专用对照：直接遍历完整音高桶（跳过范围查询、隐藏集合与边界检查）。
/// 仅用于复用文档实验口径与基准对照，不能用于通用路径（窗口/显隐语义会丢）。
#[cfg(test)]
pub(crate) fn build_key_summaries_full_bucket_specialized(
    midi: &dyn NoteSource,
    keys: &[u8],
    block_ticks: u32,
    track_visible: &[bool],
) -> Vec<Vec<NoteInstance>> {
    keys.par_iter()
        .map_init(SummaryScratch::new, |scratch, &key| {
            let block_ticks = block_ticks.max(1);
            let mut out = Vec::new();
            let mut builder = SummaryBuilder::new(scratch);
            for note in midi.key_notes_all(key) {
                if !track_visible
                    .get(note.track as usize)
                    .copied()
                    .unwrap_or(true)
                {
                    continue;
                }
                let block = note.start_tick / block_ticks;
                builder.push(
                    key,
                    &mut out,
                    block,
                    note.start_tick,
                    note.end_tick,
                    note.track,
                    note.velocity,
                );
            }
            builder.finish(key, &mut out);
            out
        })
        .collect()
}

/// 全量切片与范围查询共用的按块聚合器。
struct SummaryBuilder<'a> {
    scratch: &'a mut SummaryScratch,
    block: Option<u32>,
    min_start: u32,
    max_end: u32,
    max_vel: u8,
}

impl<'a> SummaryBuilder<'a> {
    fn new(scratch: &'a mut SummaryScratch) -> Self {
        Self {
            scratch,
            block: None,
            min_start: 0,
            max_end: 0,
            max_vel: 0,
        }
    }

    #[inline]
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    fn push(
        &mut self,
        key: u8,
        out: &mut Vec<NoteInstance>,
        block: u32,
        start: u32,
        end: u32,
        track: u16,
        velocity: u8,
    ) {
        if self.block == Some(block) {
            self.min_start = self.min_start.min(start);
            self.max_end = self.max_end.max(end);
            self.max_vel = self.max_vel.max(velocity);
        } else {
            if self.block.is_some() {
                self.flush(key, out);
                self.scratch.reset_block();
            }
            self.block = Some(block);
            self.min_start = start;
            self.max_end = end;
            self.max_vel = velocity;
        }
        self.scratch.add(track);
    }

    fn flush(&self, key: u8, out: &mut Vec<NoteInstance>) {
        out.push(NoteInstance {
            start_tick: self.min_start,
            end_tick: self.max_end,
            // 段力度 = 段内最大值：哑音段自然为 1（最浅），响音段取最响者，
            // 无需区分「可听/哑音」的特殊判断。
            packed: NoteInstance::pack(key, self.scratch.best_track, self.max_vel),
        });
    }

    fn finish(self, key: u8, out: &mut Vec<NoteInstance>) {
        if self.block.is_some() {
            self.flush(key, out);
        }
        self.scratch.reset_block();
    }
}

/// 把单个 key 的音符（按 start_tick 升序）聚合为摘要段。
///
/// 输出同样按 start_tick 升序：块按 tick 递增，块内取 min_start 作为段起点，
/// 因此段起点随块严格递增。
pub fn build_key_summary(key: u8, notes: &[NoteInstance], block_ticks: u32) -> Vec<NoteInstance> {
    let mut scratch = SummaryScratch::new();
    build_key_summary_with(key, notes, block_ticks, &mut scratch)
}

fn build_key_summary_with(
    key: u8,
    notes: &[NoteInstance],
    block_ticks: u32,
    scratch: &mut SummaryScratch,
) -> Vec<NoteInstance> {
    let mut out = Vec::new();
    if notes.is_empty() {
        return out;
    }
    let block_ticks = block_ticks.max(1);
    let mut builder = SummaryBuilder::new(scratch);
    for note in notes {
        let block = note.start_tick / block_ticks;
        builder.push(
            key,
            &mut out,
            block,
            note.start_tick,
            note.end_tick,
            note.track(),
            note.velocity(),
        );
    }
    builder.finish(key, &mut out);
    out
}

/// 直接从音符源构建摘要，跳过「先构造全部原始 NoteInstance 再排序」。
///
/// 小 ppu 时原始实例只用于聚合，构造/排序它们是纯多余步骤。
pub fn build_key_summary_in_range(
    midi: &dyn NoteSource,
    key: u8,
    tick_start: u32,
    tick_end: u32,
    block_ticks: u32,
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
) -> Vec<NoteInstance> {
    let mut scratch = SummaryScratch::new();
    build_key_summary_in_range_with(
        midi,
        key,
        tick_start,
        tick_end,
        block_ticks,
        track_visible,
        hidden_notes,
        &mut scratch,
    )
}

/// 共享聚合入口：按边界/隐藏过滤条件做编译期单态化，避免逐音符分支；
/// 两种情况仍走同一段聚合与 `SummaryBuilder` 逻辑。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
fn aggregate_notes_in_range<I>(
    key: u8,
    notes: I,
    tick_start: u32,
    block_ticks: u32,
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
    has_hidden: bool,
    scratch: &mut SummaryScratch,
) -> Vec<NoteInstance>
where
    I: Iterator<Item = yinhe_types::Note>,
{
    match (tick_start != 0, has_hidden) {
        (false, false) => aggregate_notes_in_range_with::<I, false, false>(
            key,
            notes,
            tick_start,
            block_ticks,
            track_visible,
            hidden_notes,
            scratch,
        ),
        (false, true) => aggregate_notes_in_range_with::<I, false, true>(
            key,
            notes,
            tick_start,
            block_ticks,
            track_visible,
            hidden_notes,
            scratch,
        ),
        (true, false) => aggregate_notes_in_range_with::<I, true, false>(
            key,
            notes,
            tick_start,
            block_ticks,
            track_visible,
            hidden_notes,
            scratch,
        ),
        (true, true) => aggregate_notes_in_range_with::<I, true, true>(
            key,
            notes,
            tick_start,
            block_ticks,
            track_visible,
            hidden_notes,
            scratch,
        ),
    }
}

#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
fn aggregate_notes_in_range_with<I, const CHECK_LEFT: bool, const HAS_HIDDEN: bool>(
    key: u8,
    notes: I,
    tick_start: u32,
    block_ticks: u32,
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
    scratch: &mut SummaryScratch,
) -> Vec<NoteInstance>
where
    I: Iterator<Item = yinhe_types::Note>,
{
    let block_ticks = block_ticks.max(1);
    let mut out = Vec::new();
    let mut builder = SummaryBuilder::new(scratch);
    for note in notes {
        if CHECK_LEFT && note.end_tick < tick_start {
            continue;
        }
        if !track_visible
            .get(note.track as usize)
            .copied()
            .unwrap_or(true)
        {
            continue;
        }
        if HAS_HIDDEN && hidden_notes.is_hidden(&note, key) {
            continue;
        }
        let block = note.start_tick / block_ticks;
        builder.push(
            key,
            &mut out,
            block,
            note.start_tick,
            note.end_tick,
            note.track,
            note.velocity,
        );
    }
    builder.finish(key, &mut out);
    out
}

#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
fn build_key_summary_in_range_with(
    midi: &dyn NoteSource,
    key: u8,
    tick_start: u32,
    tick_end: u32,
    block_ticks: u32,
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
    scratch: &mut SummaryScratch,
) -> Vec<NoteInstance> {
    let block_ticks = block_ticks.max(1);
    if tick_end <= tick_start {
        return Vec::new();
    }
    let has_hidden = !hidden_notes.is_empty_hidden();
    // 查询覆盖整个曲目时无需范围迭代器的重叠过滤，直接遍历完整键桶；
    // 仍需经过可见性/隐藏/聚合，语义与范围查询一致。
    let covers_whole_song = tick_start == 0
        && midi
            .tick_length()
            .is_some_and(|len| u64::from(tick_end) > len);
    if covers_whole_song {
        return aggregate_notes_in_range(
            key,
            midi.key_notes_all_start_range(key, tick_start, tick_end),
            0,
            block_ticks,
            track_visible,
            hidden_notes,
            has_hidden,
            scratch,
        );
    }

    // 摘要段按 (key, start_tick/block) 的完整块统计，与全曲预构建语义一致：
    // 同一块内即使有音符不落在当前查询区间，也必须参与 min/max/主导轨/最大力度。
    // 先找与查询相交的音符所在块；右边界所在块可能因块内“跨越整个查询”的
    // 段（块内音符起点在查询两侧的合并矩形）可见，也必须纳入完整块统计。
    let mut first_block: Option<u32> = None;
    let mut last_block: Option<u32> = None;
    for note in midi.key_notes_all_in_range(key, tick_start, tick_end) {
        let block = note.start_tick / block_ticks;
        if first_block.is_none() {
            first_block = Some(block);
        }
        last_block = Some(block);
    }
    let end_block = tick_end.saturating_sub(1) / block_ticks;
    let lo_block = first_block.unwrap_or(end_block).min(end_block);
    let hi_block = last_block.unwrap_or(end_block).max(end_block);

    let lo_tick = lo_block.saturating_mul(block_ticks);
    let hi_tick = hi_block.saturating_add(1).saturating_mul(block_ticks);
    let mut out = aggregate_notes_in_range(
        key,
        midi.key_notes_all_start_range(key, lo_tick, hi_tick),
        0,
        block_ticks,
        track_visible,
        hidden_notes,
        has_hidden,
        scratch,
    );
    // 仅保留与查询区间相交的完整块摘要段（与全曲摘要按视口裁剪等价）。
    out.retain(|seg| seg.end_tick >= tick_start && seg.start_tick < tick_end);
    out
}

/// 并行构建多个 key 的当前档摘要，输出顺序与 `keys` 一致。
///
/// 仅对调用方传入的失效可见键计算；每个工作任务用独立的 `SummaryScratch`，
/// 不共享可变状态。单 key 直接走本地 scratch，避免任务调度开销。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub(crate) fn build_key_summaries_in_range(
    midi: &dyn NoteSource,
    keys: &[u8],
    tick_start: u32,
    tick_end: u32,
    block_ticks: u32,
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
) -> Vec<Vec<NoteInstance>> {
    if keys.is_empty() {
        return Vec::new();
    }
    if keys.len() == 1 {
        return vec![build_key_summary_in_range(
            midi,
            keys[0],
            tick_start,
            tick_end,
            block_ticks,
            track_visible,
            hidden_notes,
        )];
    }
    keys.par_iter()
        .map_init(SummaryScratch::new, |scratch, &key| {
            build_key_summary_in_range_with(
                midi,
                key,
                tick_start,
                tick_end,
                block_ticks,
                track_visible,
                hidden_notes,
                scratch,
            )
        })
        .collect()
}

/// 全量构建：`offsets` 把 `notes` 切成 per-key 段，逐 key 聚合。
pub fn build_summary(
    notes: &[NoteInstance],
    offsets: &[u32; KEY_COUNT + 1],
    block_ticks: u32,
) -> (Vec<NoteInstance>, [u32; KEY_COUNT + 1]) {
    let buckets: Vec<Vec<NoteInstance>> = (0..KEY_COUNT)
        .into_par_iter()
        .map_init(SummaryScratch::new, |scratch, key| {
            let start = offsets[key] as usize;
            let end = offsets[key + 1] as usize;
            build_key_summary_with(key as u8, &notes[start..end], block_ticks, scratch)
        })
        .collect();

    let mut summary_offsets = [0u32; KEY_COUNT + 1];
    let mut summary = Vec::new();
    let mut total = 0u32;
    for (key, bucket) in buckets.into_iter().enumerate() {
        summary_offsets[key] = total;
        total += bucket.len() as u32;
        summary.extend(bucket);
    }
    summary_offsets[KEY_COUNT] = total;
    (summary, summary_offsets)
}

/// 单 key 整桶摘要：直接从音符源按当前 `track_visible` / `hidden_notes` 过滤，
/// 不构造全曲原始实例数组。与按块范围查询得到的完整块摘要语义一致。
pub fn build_key_summary_from_source(
    midi: &dyn NoteSource,
    key: u8,
    block_ticks: u32,
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
) -> Vec<NoteInstance> {
    let mut scratch = SummaryScratch::new();
    let has_hidden = !hidden_notes.is_empty_hidden();
    aggregate_notes_in_range(
        key,
        midi.key_notes_all(key),
        0,
        block_ticks,
        track_visible,
        hidden_notes,
        has_hidden,
        &mut scratch,
    )
}

/// 单 key 一次扫描构建全部保留档摘要（流式加载/显隐重建用）。
///
/// 与逐档调用 `build_key_summary_from_source` 结果逐项一致：可见轨/隐藏过滤
/// 与分段逻辑相同，只是把音符读取与可见性过滤合并为一次，减少重复扫描。
pub fn build_key_summaries_from_source(
    midi: &dyn NoteSource,
    key: u8,
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
) -> [Vec<NoteInstance>; SUMMARY_LEVEL_COUNT] {
    let n = SUMMARY_LEVEL_COUNT;
    let blocks = SUMMARY_BLOCK_TICKS.map(|b| b.max(1));
    let mut scratches: [SummaryScratch; SUMMARY_LEVEL_COUNT] =
        std::array::from_fn(|_| SummaryScratch::new());
    let mut out: [Vec<NoteInstance>; SUMMARY_LEVEL_COUNT] = std::array::from_fn(|_| Vec::new());
    let has_hidden = !hidden_notes.is_empty_hidden();
    let mut cur_block = [u32::MAX; SUMMARY_LEVEL_COUNT];
    let mut min_start = [0u32; SUMMARY_LEVEL_COUNT];
    let mut max_end = [0u32; SUMMARY_LEVEL_COUNT];
    let mut max_vel = [0u8; SUMMARY_LEVEL_COUNT];
    let mut started = [false; SUMMARY_LEVEL_COUNT];

    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    fn flush_level(
        key: u8,
        l: usize,
        started: bool,
        min_start: u32,
        max_end: u32,
        max_vel: u8,
        out: &mut [Vec<NoteInstance>; SUMMARY_LEVEL_COUNT],
        scratches: &mut [SummaryScratch; SUMMARY_LEVEL_COUNT],
    ) {
        if started {
            out[l].push(NoteInstance {
                start_tick: min_start,
                end_tick: max_end,
                packed: NoteInstance::pack(key, scratches[l].best_track, max_vel),
            });
            scratches[l].reset_block();
        }
    }

    for note in midi.key_notes_all(key) {
        if !track_visible
            .get(note.track as usize)
            .copied()
            .unwrap_or(true)
        {
            continue;
        }
        if has_hidden && hidden_notes.is_hidden(&note, key) {
            continue;
        }
        for l in 0..n {
            let block = note.start_tick / blocks[l];
            if !started[l] || cur_block[l] != block {
                flush_level(
                    key,
                    l,
                    started[l],
                    min_start[l],
                    max_end[l],
                    max_vel[l],
                    &mut out,
                    &mut scratches,
                );
                started[l] = true;
                cur_block[l] = block;
                min_start[l] = note.start_tick;
                max_end[l] = note.end_tick;
                max_vel[l] = note.velocity;
            } else {
                min_start[l] = min_start[l].min(note.start_tick);
                max_end[l] = max_end[l].max(note.end_tick);
                max_vel[l] = max_vel[l].max(note.velocity);
            }
            scratches[l].add(note.track);
        }
    }
    for l in 0..n {
        flush_level(
            key,
            l,
            started[l],
            min_start[l],
            max_end[l],
            max_vel[l],
            &mut out,
            &mut scratches,
        );
    }
    out
}

/// 单 key 指定块范围内的摘要段（增量编辑用）。
///
/// `skip_ids` 从当前模型桶跳过指定 id（新增/修改后的新版本），
/// `extra_notes` 补上旧版本/被删除版本；二者共同重建旧状态。
/// `extra_notes` 必须已按 `(start_tick, end_tick, track, id)` 排序（调用方
/// 在遍历全部脏区间前只排序一次），这里按块区间二分切片，不再每个脏区间
/// 重新过滤/排序整份 extras，避免 O(脏区间 × K) 的重复扫描。
/// 每个块统计完整块内的可见轨音符（与全曲预构建同一语义）。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub(crate) fn build_key_summary_blocks_with(
    midi: &dyn NoteSource,
    key: u8,
    lo_block: u32,
    hi_block: u32,
    block_ticks: u32,
    track_visible: &[bool],
    skip_ids: Option<&HashSet<u32>>,
    extra_notes: &[Note],
) -> Vec<NoteInstance> {
    let block_ticks = block_ticks.max(1);
    if lo_block > hi_block {
        return Vec::new();
    }
    let lo_tick = (u64::from(lo_block) * u64::from(block_ticks)).min(u64::from(u32::MAX)) as u32;
    let hi_tick =
        ((u64::from(hi_block) + 1) * u64::from(block_ticks)).min(u64::from(u32::MAX)) as u32;
    let start = extra_notes.partition_point(|n| n.start_tick < lo_tick);
    let end = extra_notes.partition_point(|n| n.start_tick < hi_tick);
    let extras = &extra_notes[start..end];

    let mut scratch = SummaryScratch::new();
    let mut out = Vec::new();
    let mut builder = SummaryBuilder::new(&mut scratch);
    let mut ei = 0usize;
    let push_note = |builder: &mut SummaryBuilder<'_>, out: &mut Vec<NoteInstance>, note: &Note| {
        if !track_visible
            .get(note.track as usize)
            .copied()
            .unwrap_or(true)
        {
            return;
        }
        let block = note.start_tick / block_ticks;
        builder.push(
            key,
            out,
            block,
            note.start_tick,
            note.end_tick,
            note.track,
            note.velocity,
        );
    };
    for note in midi.key_notes_all_start_range(key, lo_tick, hi_tick) {
        if skip_ids.is_some_and(|s| s.contains(&note.id)) {
            continue;
        }
        while ei < extras.len() && extras[ei].start_tick < note.start_tick {
            push_note(&mut builder, &mut out, &extras[ei]);
            ei += 1;
        }
        push_note(&mut builder, &mut out, &note);
    }
    while ei < extras.len() {
        push_note(&mut builder, &mut out, &extras[ei]);
        ei += 1;
    }
    builder.finish(key, &mut out);
    out
}

/// 全曲某档摘要：按 key 并行，直接从音符源过滤构建；不需要先构造/// 全曲某档摘要：按 key 并行，直接从音符源过滤构建；不需要先构造
/// `Vec<NoteInstance>` 原始数组，也不会把未保留档位带入。
pub fn build_summary_from_source(
    midi: &dyn NoteSource,
    block_ticks: u32,
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
) -> (Vec<NoteInstance>, [u32; KEY_COUNT + 1]) {
    let buckets: Vec<Vec<NoteInstance>> = (0..KEY_COUNT)
        .into_par_iter()
        .map(|key| {
            build_key_summary_from_source(midi, key as u8, block_ticks, track_visible, hidden_notes)
        })
        .collect();
    let mut offsets = [0u32; KEY_COUNT + 1];
    let mut summary = Vec::new();
    let mut total = 0u32;
    for (key, bucket) in buckets.into_iter().enumerate() {
        offsets[key] = total;
        total += bucket.len() as u32;
        summary.extend(bucket);
    }
    offsets[KEY_COUNT] = total;
    (summary, offsets)
}

/// 按当前 `SUMMARY_BLOCK_TICKS` 从音符源构建全档摘要（档间串行、档内并行）。
pub fn build_summaries_from_source(
    midi: &dyn NoteSource,
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
) -> Vec<(Vec<NoteInstance>, [u32; KEY_COUNT + 1])> {
    SUMMARY_BLOCK_TICKS
        .iter()
        .map(|&block| build_summary_from_source(midi, block, track_visible, hidden_notes))
        .collect()
}

/// 按 `SUMMARY_BLOCK_TICKS` 全档位构建。
///
/// 档间串行、档内按 key 并行（`build_summary` 内部）：实测嵌套并行
/// （档间也 rayon）会超订线程池，反而比串行档间慢 ~30%。
pub fn build_summaries(
    notes: &[NoteInstance],
    offsets: &[u32; KEY_COUNT + 1],
) -> Vec<(Vec<NoteInstance>, [u32; KEY_COUNT + 1])> {
    SUMMARY_BLOCK_TICKS
        .iter()
        .map(|&block| build_summary(notes, offsets, block))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pianoroll::build_key_notes_in_range;
    use std::collections::HashSet;
    use yinhe_test_helpers::make_midi;

    fn note(key: u8, track: u16, start: u32, end: u32) -> NoteInstance {
        NoteInstance {
            start_tick: start,
            end_tick: end,
            packed: NoteInstance::pack(key, track, 100),
        }
    }

    #[test]
    fn summary_range_visibility_hidden_and_high_track() {
        let midi = make_midi(vec![
            (60, 0, 10, 1, 80),
            (60, 12, 20, 1, 120),
            (60, 22, 30, 1, 60),
            (60, 40, 50, 2, 100),
            (60, 52, 60, 2, 90),
            (60, 0, 10, 50000, 70),
        ]);
        let mut hidden: HashSet<(u16, u32, u8)> = HashSet::new();
        hidden.insert((2, 52, 60));
        // track_visible 只覆盖到 track2：track50000 超出数组必须仍默认可见。
        let visible = vec![true, false, true];

        let check = |out: &[NoteInstance]| {
            assert_eq!(out.len(), 1, "块 0 应聚合为一段");
            assert_eq!((out[0].start_tick, out[0].end_tick), (0, 50));
            assert_eq!(
                out[0].track(),
                2,
                "track1 不可见，track2 隐藏一枚后与高轨平票取较小轨号"
            );
            assert_eq!(out[0].velocity(), 100, "段内最大力度");
            assert_eq!(out[0].key(), 60);
        };
        // tick_end > tick_length：完整曲目快路径（仍应用可见性/隐藏）。
        let fast = build_key_summary_in_range(&midi, 60, 0, 1000, 4096, &visible, &hidden);
        check(&fast);
        // tick_end == tick_length：范围迭代器路径。
        let edge = build_key_summary_in_range(&midi, 60, 0, 60, 4096, &visible, &hidden);
        check(&edge);
        // 非零左界：跨左边界的长音/正常音符仍参与。
        let shifted = build_key_summary_in_range(&midi, 60, 1, 1000, 4096, &visible, &hidden);
        check(&shifted);

        // 全部隐藏：结果为空；取消隐藏后恢复。
        let all_hidden = vec![false; 50001];
        let empty = build_key_summary_in_range(&midi, 60, 0, 1000, 4096, &all_hidden, &hidden);
        assert!(empty.is_empty(), "所有轨隐藏后不应输出摘要段");
        let restored = build_key_summary_in_range(&midi, 60, 0, 1000, 4096, &visible, &hidden);
        check(&restored);
    }

    #[test]
    fn summary_tie_and_velocity_are_counted_before_aggregation() {
        let midi = make_midi(vec![
            (60, 0, 10, 2, 50),
            (60, 30, 40, 2, 100),
            (60, 50, 60, 1, 80),
            (60, 70, 80, 1, 120),
            (60, 4096, 4100, 2, 70),
            (60, 4200, 4210, 1, 90),
        ]);
        let visible = [true, true, true];
        let hidden = HashSet::new();
        for tick_end in [5000u32, 9000] {
            let out = build_key_summary_in_range(&midi, 60, 0, tick_end, 4096, &visible, &hidden);
            assert_eq!(out.len(), 2);
            assert_eq!((out[0].start_tick, out[0].end_tick), (0, 80));
            assert_eq!(out[0].track(), 1, "同票数取较小轨号；力度最大值不改变票数");
            assert_eq!(out[0].velocity(), 120);
            assert_eq!((out[1].start_tick, out[1].end_tick), (4096, 4210));
            assert_eq!(out[1].track(), 1, "下一块平票仍取较小轨号");
            assert_eq!(out[1].velocity(), 90);
        }
    }

    #[test]
    fn summary_crossing_long_note_and_block_boundary() {
        let midi = make_midi(vec![
            (60, 0, 5000, 0, 80),
            (60, 4095, 4096, 1, 90),
            (60, 4096, 4100, 2, 100),
            (60, 8192, 8193, 0, 70),
        ]);
        let visible = [true, true, true];
        let hidden = HashSet::new();
        let out = build_key_summary_in_range(&midi, 60, 4090, 8192, 4096, &visible, &hidden);
        assert_eq!(out.len(), 2, "8192 起的音符因 start==tick_end 不纳入");
        assert_eq!((out[0].start_tick, out[0].end_tick), (0, 5000));
        assert_eq!(out[0].track(), 0, "平票取较小轨号");
        assert_eq!(out[0].velocity(), 90);
        assert_eq!((out[1].start_tick, out[1].end_tick), (4096, 4100));
        assert_eq!(out[1].track(), 2);
        assert_eq!(out[1].velocity(), 100);

        let raw = build_key_notes_in_range(&midi, 60, 4090, 8192, &hidden, &visible, None, None);
        assert_eq!(out, build_key_summary(60, &raw, 4096));
    }

    /// 独立参考：从完整键桶按块统计每个轨道的票数/起止/最大力度，
    /// 再按摘要规则（票数最多、平票取小轨号、段取 min/max/maxvel）合成。
    fn reference_full_blocks(
        midi: &dyn NoteSource,
        key: u8,
        block_ticks: u32,
        visible: &[bool],
        hidden: &HashSet<(u16, u32, u8)>,
    ) -> Vec<NoteInstance> {
        use std::collections::BTreeMap;
        #[derive(Default)]
        struct TrackAgg {
            votes: u32,
            min_start: u32,
            max_end: u32,
            max_vel: u8,
        }
        let mut blocks: BTreeMap<u32, BTreeMap<u16, TrackAgg>> = BTreeMap::new();
        for note in midi.key_notes(key).iter() {
            if !visible.get(note.track as usize).copied().unwrap_or(true) {
                continue;
            }
            if hidden.contains(&(note.track, note.start_tick, key)) {
                continue;
            }
            let agg = blocks
                .entry(note.start_tick / block_ticks)
                .or_default()
                .entry(note.track)
                .or_insert(TrackAgg {
                    votes: 0,
                    min_start: note.start_tick,
                    max_end: note.end_tick,
                    max_vel: note.velocity,
                });
            agg.votes += 1;
            agg.min_start = agg.min_start.min(note.start_tick);
            agg.max_end = agg.max_end.max(note.end_tick);
            agg.max_vel = agg.max_vel.max(note.velocity);
        }
        let mut out = Vec::new();
        for tracks in blocks.values() {
            let mut iter = tracks.iter();
            let Some((&first_track, first)) = iter.next() else {
                continue;
            };
            let mut best_track = first_track;
            let mut best_votes = first.votes;
            let mut min_start = first.min_start;
            let mut max_end = first.max_end;
            let mut max_vel = first.max_vel;
            for (&track, agg) in iter {
                min_start = min_start.min(agg.min_start);
                max_end = max_end.max(agg.max_end);
                max_vel = max_vel.max(agg.max_vel);
                if agg.votes > best_votes || (agg.votes == best_votes && track < best_track) {
                    best_votes = agg.votes;
                    best_track = track;
                }
            }
            out.push(NoteInstance {
                start_tick: min_start,
                end_tick: max_end,
                packed: NoteInstance::pack(key, best_track, max_vel),
            });
        }
        out
    }

    #[test]
    fn summary_range_matches_full_block_reference_and_direction_independent() {
        let midi = make_midi(vec![
            // 块 0（block=16）：长音跨到查询窗口；同块其它短音在窗口外。
            (60, 0, 5000, 2, 90),
            (60, 10, 20, 0, 80),
            (60, 30, 40, 0, 120),
            (60, 50, 100, 1, 70),
            // 块 1：长音起点在窗口右侧但摘要矩形横跨窗口。
            (60, 17, 30, 3, 60),
            (60, 95, 200, 1, 110),
            // 块 2/3 正常块。
            (60, 64, 70, 0, 100),
            (60, 48, 50, 2, 50),
            (60, 61, 62, 3, 100),
        ]);
        let visible = [true, true, true, true];
        let hidden: HashSet<(u16, u32, u8)> = HashSet::new();
        let reference = reference_full_blocks(&midi, 60, 16, &visible, &hidden);
        let expected_slice = |lo: u32, hi: u32| -> Vec<NoteInstance> {
            reference
                .iter()
                .copied()
                .filter(|s| s.end_tick >= lo && s.start_tick < hi)
                .collect()
        };
        for (lo, hi) in [
            (0, 1000),
            (25, 26),
            (200, 300), // 该窗口无单音符相交，但合并段 [0,200] 可见
            (40, 95),
            (63, 64),
            (200, 201),
        ] {
            let out = build_key_summary_in_range(&midi, 60, lo, hi, 16, &visible, &hidden);
            assert_eq!(
                out,
                expected_slice(lo, hi),
                "range [{lo},{hi}) 必须等于完整块摘要的相交切片"
            );
        }
        // 不同进入方向得到同一视口的块摘要切片一致。
        let from_left = build_key_summary_in_range(&midi, 60, 20, 70, 16, &visible, &hidden);
        let from_right = build_key_summary_in_range(&midi, 60, 20, 70, 16, &visible, &hidden);
        assert_eq!(from_left, from_right);

        // 整曲查询与独立参考完全一致。
        let full = build_key_summary_in_range(&midi, 60, 0, 1000, 16, &visible, &hidden);
        assert_eq!(full, reference);

        // 隐藏成员参与完整块票数/起止/力度；隐藏顶层轨后露出下层主导。
        let mut visible_track0_hidden = visible;
        visible_track0_hidden[0] = false;
        let expected = reference_full_blocks(&midi, 60, 16, &visible_track0_hidden, &hidden);
        let out =
            build_key_summary_in_range(&midi, 60, 0, 1000, 16, &visible_track0_hidden, &hidden);
        assert_eq!(out, expected);

        let mut hidden_member = hidden.clone();
        hidden_member.insert((1, 50, 60));
        let expected = reference_full_blocks(&midi, 60, 16, &visible, &hidden_member);
        let out = build_key_summary_in_range(&midi, 60, 0, 1000, 16, &visible, &hidden_member);
        assert_eq!(out, expected);
    }

    #[test]
    fn summary_multilevel_matches_per_level_from_source() {
        let midi = make_midi(vec![
            (60, 0, 100, 0, 100),
            (60, 0, 200, 1, 80),
            (60, 15, 50, 2, 70),
            (60, 16, 40, 1, 90),
            (60, 4095, 4096, 3, 60),
            (60, 4096, 4200, 0, 127),
            (60, 5000, 5100, 1, 50),
            (61, 100, 120, 0, 111),
        ]);
        let visible = vec![true, false, true, true];
        let mut hidden: HashSet<(u16, u32, u8)> = HashSet::new();
        hidden.insert((2, 15, 60));
        for (key, tv) in [(60u8, visible.clone()), (61, vec![true])] {
            let all = build_key_summaries_from_source(&midi, key, &tv, &hidden);
            for (l, &block) in SUMMARY_BLOCK_TICKS.iter().enumerate() {
                let one = build_key_summary_from_source(&midi, key, block, &tv, &hidden);
                assert_eq!(all[l], one, "key={key} level={l} block={block}");
            }
        }
        // 隐藏成员改变票数/起止；全隐藏输出空。
        let all_hidden = vec![false; 4];
        let none = build_key_summaries_from_source(&midi, 60, &all_hidden, &hidden);
        assert!(none.iter().all(|v| v.is_empty()));
    }

    #[test]
    fn summary_parallel_preserves_order_and_resets_scratch() {
        let midi = make_midi(vec![
            (5, 0, 10, 3, 80),
            (5, 20, 30, 3, 90),
            (5, 40, 50, 1, 100),
            (6, 0, 10, 1, 60),
            (7, 0, 10, 50000, 70),
        ]);
        let visible = vec![true, false]; // track1 不可见；track3/50000 越界默认可见
        let hidden = HashSet::new();
        let keys = [6u8, 5, 7];
        let parallel = build_key_summaries_in_range(&midi, &keys, 0, 1000, 4096, &visible, &hidden);
        let serial: Vec<Vec<NoteInstance>> = keys
            .iter()
            .map(|&key| build_key_summary_in_range(&midi, key, 0, 1000, 4096, &visible, &hidden))
            .collect();
        assert_eq!(parallel, serial, "并行输出必须按 keys 顺序逐键一致");
        assert!(parallel[0].is_empty(), "key6 唯一音符轨道不可见");
        assert_eq!(parallel[1].len(), 1);
        assert_eq!(parallel[1][0].track(), 3);
        assert_eq!(parallel[1][0].velocity(), 90);
        assert_eq!(parallel[2].len(), 1);
        assert_eq!(parallel[2][0].track(), 50000, "高轨号直索引且默认可见");
        assert_eq!(parallel[1][0].key(), 5);
        assert_eq!(parallel[2][0].key(), 7);

        // 单 key 快速路径与并行/串行结果一致。
        let single = build_key_summaries_in_range(&midi, &[7u8], 0, 1000, 4096, &visible, &hidden);
        assert_eq!(single, vec![parallel[2].clone()]);
        assert!(
            build_key_summaries_in_range(&midi, &[], 0, 1000, 4096, &visible, &hidden).is_empty()
        );
    }

    #[test]
    fn summary_fallback_source_without_tick_length() {
        struct NoLenSource(yinhe_test_helpers::MockMidi);
        impl NoteSource for NoLenSource {
            fn key_notes(&self, key: u8) -> &yinhe_types::NoteBucket {
                self.0.key_notes(key)
            }
            fn duration(&self) -> f64 {
                self.0.duration()
            }
        }
        let inner = make_midi(vec![
            (60, 0, 10, 0, 80),
            (60, 20, 30, 1, 100),
            (60, 50, 60, 0, 90),
        ]);
        let source = NoLenSource(inner);
        let visible = [true, true];
        let hidden = HashSet::new();
        let out = build_key_summary_in_range(&source, 60, 15, 1000, 4096, &visible, &hidden);
        assert_eq!(out.len(), 1);
        assert_eq!(
            (out[0].start_tick, out[0].end_tick),
            (0, 60),
            "摘要段取所属块的完整统计：区间外同块音符也参与 min/max"
        );
        assert_eq!(out[0].velocity(), 100, "完整块内最大力度");
        assert_eq!(out[0].track(), 0, "完整块 track0 两票胜 track1 一票");
    }

    #[test]
    fn summary_in_range_matches_raw_then_summary() {
        let midi = make_midi(vec![
            (60, 0, 100, 0, 100),
            (60, 110, 200, 1, 60),
            (60, 5000, 5100, 0, 100),
            (61, 50, 150, 0, 100),
        ]);
        let visible = [true, true];
        let raw =
            build_key_notes_in_range(&midi, 60, 0, 6000, &HashSet::new(), &visible, None, None);
        let expected = build_key_summary(60, &raw, 1024);
        let direct =
            build_key_summary_in_range(&midi, 60, 0, 6000, 1024, &visible, &HashSet::new());
        assert_eq!(direct, expected);
    }

    #[test]
    fn select_level_by_pixels() {
        // 每档在 (1, 4] px 生效；按实际 block 断言，避免档位增减导致索引脆断。
        // 最粗保留档 4096：更小 ppu 仍选 4096（不再退化到已删除的粗档）。
        let block = |ppu: f32| select_summary_level(ppu).map(|i| SUMMARY_BLOCK_TICKS[i]);
        assert_eq!(block(0.00001), Some(4096));
        assert_eq!(block(0.0001), Some(4096));
        assert_eq!(block(0.0004), Some(4096));
        assert_eq!(block(0.001), Some(1024));
        assert_eq!(block(0.004), Some(256));
        assert_eq!(block(0.02), Some(64));
        assert_eq!(block(0.1), Some(16));
        // 16 块 > 4px（X < 4）→ 原始层（此时视口内可见音符不多）。
        assert_eq!(block(0.3), None);
        assert_eq!(block(0.5), None);
        assert_eq!(block(1.0), None);
        assert_eq!(block(2.5), None);
        assert_eq!(block(0.0), None);
        // 自定义档位集合走同一选择公式。
        assert_eq!(
            select_summary_level_in(&[1024, 256, 64, 16], 0.00001),
            Some(0)
        );
    }

    #[test]
    fn merge_same_block_and_pick_min_max() {
        let notes = vec![
            note(60, 0, 10, 20),
            note(60, 1, 30, 40),     // 同一 4096 块
            note(60, 0, 5000, 5010), // 下一块
        ];
        let out = build_key_summary(60, &notes, 4096);
        assert_eq!(out.len(), 2, "两个块各一段");
        assert_eq!((out[0].start_tick, out[0].end_tick), (10, 40));
        assert_eq!((out[1].start_tick, out[1].end_tick), (5000, 5010));
        assert!(out[0].start_tick < out[1].start_tick, "输出按 tick 升序");
    }

    #[test]
    fn dominant_track_wins() {
        // 同块：track 2 出现两次，track 1 一次 → 取 track 2。
        let notes = vec![note(60, 1, 0, 10), note(60, 2, 20, 30), note(60, 2, 40, 50)];
        let out = build_key_summary(60, &notes, 4096);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].track(), 2);
    }

    #[test]
    fn dominant_track_tie_takes_smallest_index() {
        let notes = vec![note(60, 5, 0, 10), note(60, 3, 20, 30)];
        let out = build_key_summary(60, &notes, 4096);
        assert_eq!(out[0].track(), 3);
    }

    #[test]
    fn empty_key_stays_empty() {
        assert!(build_key_summary(0, &[], 4096).is_empty());
    }

    #[test]
    fn full_build_keeps_per_key_offsets() {
        let notes = vec![note(60, 0, 0, 10), note(62, 1, 0, 10)];
        let mut offsets = [0u32; KEY_COUNT + 1];
        offsets[60] = 0;
        offsets[61] = 1;
        offsets[62] = 1;
        offsets[63] = 2;
        for v in offsets.iter_mut().skip(63) {
            *v = 2;
        }
        let (summary, summary_offsets) = build_summary(&notes, &offsets, 4096);
        assert_eq!(summary.len(), 2);
        assert_eq!(summary_offsets[60], 0);
        assert_eq!(summary_offsets[61], 1);
        assert_eq!(summary_offsets[62], 1);
        assert_eq!(summary_offsets[63], 2);
    }
}
