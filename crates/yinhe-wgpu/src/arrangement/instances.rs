use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use rayon::prelude::*;
use yinhe_types::NoteSource;

#[cfg(test)]
use std::collections::HashSet;

use crate::vertex::NoteInstance;
use yinhe_types::ArrangementView;

/// Stack red zone threshold. When stack usage exceeds this, `stacker` will
/// allocate a new stack segment before calling the closure.
const STACK_RED_ZONE: usize = 32 * 1024;
/// New stack segment size to allocate when the red zone is exceeded.
const STACK_SIZE: usize = 1024 * 1024; // 1MB per segment

/// 子像素合并 + 视口裁剪 + track_visible 过滤，输出 NoteInstance。
///
/// 用于 `build_notes`（固定层）；拖拽 ghost 走专用共享合并函数
/// [`emit_ghost_group`]，两者采用相同的合并/裁剪规则。
///
/// `entries`：同一 (key, track) 下按 start_tick 升序的 (start, end, vel)。
/// 合并条件：相邻条目间距 ≤ `merge_gap_ticks` 个 tick（≤1 像素时合并）。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
fn flush_track_bucket(
    out: &mut Vec<NoteInstance>,
    entries: impl IntoIterator<Item = (u32, u32, u8)>,
    key: u8,
    track: usize,
    tick_start: f64,
    tick_end: f64,
    trk_first: usize,
    trk_last: usize,
    track_visible: &[bool],
    merge_gap_ticks: u32,
) {
    if track < trk_first || track >= trk_last {
        return;
    }
    if !track_visible.get(track).copied().unwrap_or(true) {
        return;
    }

    let flush = |out: &mut Vec<NoteInstance>, start: u32, end: u32, vel: u8| {
        let s = (start as f64).max(tick_start) as u32;
        let e = (end as f64).min(tick_end).max(start as f64) as u32;
        if s >= e {
            return;
        }
        out.push(NoteInstance {
            start_tick: s,
            end_tick: e,
            packed: NoteInstance::pack(key, track.min(65535) as u16, vel),
        });
    };

    // 合并相邻条目，gap ≤ merge_gap_ticks 时合并 end/vel。
    let mut state: Option<(u32, u32, u8)> = None;
    for (s, e, v) in entries {
        match state {
            None => state = Some((s, e, v)),
            Some((ms, me, mv)) => {
                if s <= me + merge_gap_ticks {
                    state = Some((ms, me.max(e), mv.max(v)));
                } else {
                    flush(out, ms, me, mv);
                    state = Some((s, e, v));
                }
            }
        }
    }
    if let Some((ms, me, mv)) = state {
        flush(out, ms, me, mv);
    }
}

/// 输出一个已合并的 ghost 音符段（带 GHOST_BIT，固定 vel=127）。
fn flush_ghost_segment(
    out: &mut Vec<NoteInstance>,
    start: u32,
    end: u32,
    key: u8,
    row: u16,
    tick_start: f64,
    tick_end: f64,
) {
    let s = (start as f64).max(tick_start) as u32;
    let e = (end as f64).min(tick_end).max(start as f64) as u32;
    if s >= e {
        return;
    }
    let mut inst = NoteInstance {
        start_tick: s,
        end_tick: e,
        packed: NoteInstance::pack(key, row, 127),
    };
    inst.set_ghost(true);
    out.push(inst);
}

/// 合并同一 `(key, row)` 内按 start 有序的 ghost 线段并输出。
///
/// 轨道 AR ghost 与通道 AR ghost 共用，统一子像素合并、视口裁剪与 ghost 标志。
fn emit_ghost_group(
    out: &mut Vec<NoteInstance>,
    entries: impl IntoIterator<Item = (u32, u32)>,
    key: u8,
    row: u16,
    tick_start: f64,
    tick_end: f64,
    merge_gap_ticks: u32,
) {
    let mut state: Option<(u32, u32)> = None;
    for (s, e) in entries {
        let e = e.max(s);
        match state {
            None => state = Some((s, e)),
            Some((ms, me)) => {
                if s <= me.saturating_add(merge_gap_ticks) {
                    state = Some((ms, me.max(e)));
                } else {
                    flush_ghost_segment(out, ms, me, key, row, tick_start, tick_end);
                    state = Some((s, e));
                }
            }
        }
    }
    if let Some((ms, me)) = state {
        flush_ghost_segment(out, ms, me, key, row, tick_start, tick_end);
    }
}

/// Build note rectangle instances with sub-pixel merging (layer 2).
/// Dependencies: track_visible, tick range (scroll_x), track range
///
/// track_range：可见音轨范围 [first, last)，由调用方按当前行布局
/// （含展开的自动化 lane）计算——均匀行假设下可用
/// ArrangementView::visible_track_range，展开后须用 ArRowLayout。
///
/// Output is 12B `NoteInstance` (semantic data only: ticks, key, track, vel).
/// All pixel positions and colors are computed in the GPU vertex shader:
///   - x/w: ticks → pixels via ppu + scroll_x (same as before)
///   - y/h: shader computes from lane_height + scroll_y + key + track
///     This means scroll_y changes do NOT invalidate the cache (same optimization
///     as PR notes).
///
/// GPU clips off-screen notes.
///
/// Uses `stacker::maybe_grow` to dynamically allocate new stack segments
/// when the current stack is close to overflowing.
pub fn build_notes(
    out: &mut Vec<NoteInstance>,
    w: f32,
    midi: &dyn NoteSource,
    view: &ArrangementView,
    track_range: (usize, usize),
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
) {
    let (tick_start, tick_end) = view.visible_tick_range(w);
    build_notes_range(
        out,
        midi,
        view,
        tick_start,
        tick_end,
        track_range,
        track_visible,
        hidden_notes,
    );
}

#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
fn build_notes_range(
    out: &mut Vec<NoteInstance>,
    midi: &dyn NoteSource,
    view: &ArrangementView,
    tick_start: f64,
    tick_end: f64,
    track_range: (usize, usize),
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
) {
    let ppu = view.base.pixels_per_tick as f32;
    let (trk_first, trk_last) = track_range;

    let note_instances: Vec<Vec<NoteInstance>> = (0u8..=yinhe_types::MAX_KEY)
        .into_par_iter()
        .filter_map(|key| {
            // Wrap key processing in stacker to get fresh stack segments on demand.
            stacker::maybe_grow(STACK_RED_ZONE, STACK_SIZE, || {
                let notes = midi.key_notes_all_in_range(key, tick_start as u32, tick_end as u32);

                let mut local = Vec::new();

                let merge_gap_ticks = (1.0 / ppu).ceil() as u32;

                // 只给窗口内的行分配桶；全轨 799 条时从 10 万个 Vec 降到几千个。
                let bucket_count = trk_last.saturating_sub(trk_first);
                let mut track_buckets: Vec<Vec<(u32, u32, u8)>> = vec![Vec::new(); bucket_count];
                for note in notes {
                    if note.start_tick as f64 > tick_end {
                        break;
                    }
                    if (note.end_tick as f64) < tick_start {
                        continue;
                    }
                    let ti = note.track as usize;
                    if ti < trk_first || ti >= trk_last {
                        continue;
                    }
                    if !track_visible.get(ti).copied().unwrap_or(true) {
                        continue;
                    }
                    if hidden_notes.is_hidden(&note, key) {
                        continue;
                    }
                    track_buckets[ti - trk_first].push((
                        note.start_tick,
                        note.end_tick,
                        note.velocity,
                    ));
                }

                for (bi, bucket) in track_buckets.iter().enumerate() {
                    let ti = trk_first + bi;
                    flush_track_bucket(
                        &mut local,
                        bucket.iter().copied(),
                        key,
                        ti,
                        tick_start,
                        tick_end,
                        trk_first,
                        trk_last,
                        track_visible,
                        merge_gap_ticks,
                    );
                }

                if local.is_empty() { None } else { Some(local) }
            })
        })
        .collect();

    out.extend(note_instances.into_iter().flatten());
}

/// 每个可见轨道行一个流式合并状态：(start, max_end, max_vel)。
///
/// 原始层与 LOD 摘要层共用同一套亚像素合并/裁剪规则，避免两条路径
/// 出现像素级差异。
struct TrackMerges {
    states: Vec<Option<(u32, u32, u8)>>,
    key: u8,
    trk_first: usize,
    tick_start: f64,
    tick_end: f64,
    merge_gap_ticks: u32,
}

impl TrackMerges {
    fn new(
        key: u8,
        trk_first: usize,
        bucket_count: usize,
        tick_start: f64,
        tick_end: f64,
        merge_gap_ticks: u32,
    ) -> Self {
        Self {
            states: vec![None; bucket_count],
            key,
            trk_first,
            tick_start,
            tick_end,
            merge_gap_ticks,
        }
    }

    /// `bi` 是相对可见行范围的轨道下标。
    fn push(&mut self, out: &mut Vec<NoteInstance>, bi: usize, start: u32, end: u32, vel: u8) {
        match self.states[bi] {
            None => self.states[bi] = Some((start, end, vel)),
            Some((ms, me, mv)) if start <= me.saturating_add(self.merge_gap_ticks) => {
                self.states[bi] = Some((ms, me.max(end), mv.max(vel)));
            }
            Some(prev) => {
                self.flush_one(out, bi, prev);
                self.states[bi] = Some((start, end, vel));
            }
        }
    }

    fn flush_one(&self, out: &mut Vec<NoteInstance>, bi: usize, (start, end, vel): (u32, u32, u8)) {
        let s = (f64::from(start)).max(self.tick_start) as u32;
        let e = (f64::from(end)).min(self.tick_end) as u32;
        if s < e {
            out.push(NoteInstance {
                start_tick: s,
                end_tick: e,
                packed: NoteInstance::pack(self.key, (self.trk_first + bi) as u16, vel),
            });
        }
    }

    fn finish(&mut self, out: &mut Vec<NoteInstance>) {
        for bi in 0..self.states.len() {
            if let Some(state) = self.states[bi].take() {
                self.flush_one(out, bi, state);
            }
        }
    }
}

/// 规划 AR 音符层的稳定预取窗口：把可见 tick 范围按可见跨度对齐并向两侧
/// 各留半屏，滚动只要还在窗口内就无需重建/重传音符层。
///
/// 返回 `(tick_start, tick_end)`，为 f64 tick；空/退化视口返回有效非空窗口。
pub fn plan_arr_window(view: &ArrangementView, w: f32) -> (f64, f64) {
    let (lo, hi) = view.visible_tick_range(w);
    if !lo.is_finite() || !hi.is_finite() {
        return (0.0, 1.0);
    }
    let span = (hi - lo).max(1.0);
    let pad = span * 0.5;
    // 向外对齐到整数 tick：span 由 f64 可见范围相减得到，末位可能随滚动抖动；
    // 窗口端点保留小数位会让缓存键每帧变化，导致 AR 音符层反复重建。
    let start = ((((lo - pad) / span).floor() * span).floor()).max(0.0);
    let end = (((hi + pad) / span).ceil() * span).ceil().max(start + 1.0);
    (start, end)
}

/// AR 音符层 CPU 构建分解（基准/YIN_PERF 诊断）。
#[derive(Clone, Copy, Debug, Default)]
pub struct ArrNoteBuildStats {
    /// 摘要聚合路径的 CPU 耗时（各 key 求和）。
    pub summary_ms: f64,
    /// 原始层遍历路径的 CPU 耗时（各 key 求和）。
    pub raw_ms: f64,
    /// 摘要路径可选段数。
    pub summary_segments: u64,
    /// 原始路径遍历的候选音符数（过滤轨道/可见性之前）。
    pub raw_candidates: u64,
    /// 最终输出实例数。
    pub emitted: u64,
}

#[cfg(feature = "tracy")]
struct ArrBuildTrace {
    summary_alloc_ns: AtomicU64,
    summary_first_ns: AtomicU64,
    summary_second_ns: AtomicU64,
    summary_flush_ns: AtomicU64,
    summary_first_candidates: AtomicU64,
    summary_first_visible: AtomicU64,
    summary_second_candidates: AtomicU64,
    summary_second_visible: AtomicU64,
    merge_finish_ns: AtomicU64,
}

#[cfg(feature = "tracy")]
impl ArrBuildTrace {
    fn new() -> Self {
        Self {
            summary_alloc_ns: AtomicU64::new(0),
            summary_first_ns: AtomicU64::new(0),
            summary_second_ns: AtomicU64::new(0),
            summary_flush_ns: AtomicU64::new(0),
            summary_first_candidates: AtomicU64::new(0),
            summary_first_visible: AtomicU64::new(0),
            summary_second_candidates: AtomicU64::new(0),
            summary_second_visible: AtomicU64::new(0),
            merge_finish_ns: AtomicU64::new(0),
        }
    }

    fn add_summary(&self, s: super::summary::SummaryRangeStats) {
        self.summary_alloc_ns
            .fetch_add(s.alloc_ns, Ordering::Relaxed);
        self.summary_first_ns
            .fetch_add(s.first_ns, Ordering::Relaxed);
        self.summary_second_ns
            .fetch_add(s.second_ns, Ordering::Relaxed);
        self.summary_flush_ns
            .fetch_add(s.flush_ns, Ordering::Relaxed);
        self.summary_first_candidates
            .fetch_add(s.first_candidates, Ordering::Relaxed);
        self.summary_first_visible
            .fetch_add(s.first_visible, Ordering::Relaxed);
        self.summary_second_candidates
            .fetch_add(s.second_candidates, Ordering::Relaxed);
        self.summary_second_visible
            .fetch_add(s.second_visible, Ordering::Relaxed);
    }
}

#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn build_notes_culled_in_window(
    out: &mut Vec<NoteInstance>,
    midi: &dyn NoteSource,
    view: &ArrangementView,
    tick_start_f: f64,
    tick_end_f: f64,
    track_range: (usize, usize),
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
) {
    let _ = build_notes_culled_in_window_timed(
        out,
        midi,
        view,
        tick_start_f,
        tick_end_f,
        track_range,
        track_visible,
        hidden_notes,
    );
}

#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn build_notes_culled_in_window_timed(
    out: &mut Vec<NoteInstance>,
    midi: &dyn NoteSource,
    view: &ArrangementView,
    tick_start_f: f64,
    tick_end_f: f64,
    track_range: (usize, usize),
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
) -> ArrNoteBuildStats {
    build_notes_culled_range(
        out,
        midi,
        view,
        tick_start_f,
        tick_end_f,
        track_range,
        track_visible,
        hidden_notes,
        None,
    )
}

/// 可协作取消的 AR 窗口实例构建：每个 key 启动前检查取消标志，
/// 丢弃尚未开始的 key 工作，尽快为最新请求让路。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn build_notes_culled_in_window_timed_cancellable(
    out: &mut Vec<NoteInstance>,
    midi: &dyn NoteSource,
    view: &ArrangementView,
    tick_start_f: f64,
    tick_end_f: f64,
    track_range: (usize, usize),
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
    cancel: &AtomicBool,
) -> ArrNoteBuildStats {
    build_notes_culled_range(
        out,
        midi,
        view,
        tick_start_f,
        tick_end_f,
        track_range,
        track_visible,
        hidden_notes,
        Some(cancel),
    )
}

/// 用 CPU Cull 构建 AR 音符层：每帧只遍历与视口相交的块，流式合并后
/// 直接写入 `out`，不保留窗口副本、不分配 12B/音符的临时桶。
///
/// 低倍率优先使用 `NoteSource::key_summary` 的 LOD 摘要；摘要不可用
/// （数据源不提供、或拖拽需要按音符隐藏）时回退原始层。
///
/// 输出顺序是「key → 按 start_tick 交错各轨道」；AR 每个轨道占独立行，
/// 行间绘制顺序不影响结果；同一轨道内仍按 start_tick 有序并做亚像素合并。
pub fn build_notes_culled(
    out: &mut Vec<NoteInstance>,
    w: f32,
    midi: &dyn NoteSource,
    view: &ArrangementView,
    track_range: (usize, usize),
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
) {
    let (tick_start_f, tick_end_f) = view.visible_tick_range(w);
    let _ = build_notes_culled_range(
        out,
        midi,
        view,
        tick_start_f,
        tick_end_f,
        track_range,
        track_visible,
        hidden_notes,
        None,
    );
}

#[derive(Default)]
struct KeyBuildMetrics {
    summary_ns: u64,
    raw_ns: u64,
    raw_candidates: u64,
    summary: super::summary::SummaryRangeStats,
    #[cfg(feature = "tracy")]
    finish_ns: u64,
}

#[allow(clippy::too_many_arguments)]
fn build_key_culled_in_range(
    midi: &dyn NoteSource,
    key: u8,
    tick_start: u32,
    tick_end: u32,
    tick_start_f: f64,
    tick_end_f: f64,
    trk_first: usize,
    trk_last: usize,
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
    summary_block: Option<u32>,
    merge_gap_ticks: u32,
) -> (Vec<NoteInstance>, KeyBuildMetrics) {
    stacker::maybe_grow(STACK_RED_ZONE, STACK_SIZE, || {
        let bucket_count = trk_last.saturating_sub(trk_first);
        let mut local = Vec::new();
        let mut metrics = KeyBuildMetrics::default();
        let mut merges = TrackMerges::new(
            key,
            trk_first,
            bucket_count,
            tick_start_f,
            tick_end_f,
            merge_gap_ticks,
        );

        if let Some(block_ticks) = summary_block {
            // AR 每轨独立行，必须按 (track, block) 聚合；只构建当前可见
            // tick 窗口涉及的块，保留区域音符窗口查询能力。
            let started = Instant::now();
            super::summary::stream_key_track_summary_in_range(
                midi,
                key,
                tick_start,
                tick_end,
                block_ticks,
                trk_first,
                trk_last,
                track_visible,
                |bi, start, end, velocity| {
                    if (f64::from(end)) < tick_start_f || (f64::from(start)) > tick_end_f {
                        return;
                    }
                    merges.push(&mut local, bi, start, end, velocity);
                },
                &mut metrics.summary,
            );
            metrics.summary_ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
            #[cfg(feature = "tracy")]
            let finish_started = Instant::now();
            merges.finish(&mut local);
            #[cfg(feature = "tracy")]
            {
                metrics.finish_ns =
                    finish_started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
            }
        } else {
            let started = Instant::now();
            let mut candidates = 0u64;
            for note in midi.key_notes_all_in_range(key, tick_start, tick_end) {
                candidates += 1;
                if note.start_tick as f64 > tick_end_f {
                    break;
                }
                if (note.end_tick as f64) < tick_start_f {
                    continue;
                }
                let ti = note.track as usize;
                if ti < trk_first || ti >= trk_last {
                    continue;
                }
                if !track_visible.get(ti).copied().unwrap_or(true) {
                    continue;
                }
                if hidden_notes.is_hidden(&note, key) {
                    continue;
                }
                merges.push(
                    &mut local,
                    ti - trk_first,
                    note.start_tick,
                    note.end_tick,
                    note.velocity,
                );
            }
            metrics.raw_ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
            metrics.raw_candidates = candidates;
            merges.finish(&mut local);
        }
        (local, metrics)
    })
}

/// 按明确的聚合参数重建单个 key 的 AR 窗口实例：用于编辑后的局部层更新。
#[allow(clippy::too_many_arguments)]
pub fn build_notes_culled_in_window_for_key(
    out: &mut Vec<NoteInstance>,
    midi: &dyn NoteSource,
    key: u8,
    tick_start_f: f64,
    tick_end_f: f64,
    track_range: (usize, usize),
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
    summary_block: Option<u32>,
    merge_gap_ticks: u32,
) {
    let tick_start = tick_start_f.max(0.0) as u32;
    let tick_end = tick_end_f.max(tick_start_f + 1.0) as u32;
    let (trk_first, trk_last) = track_range;
    let (notes, _) = build_key_culled_in_range(
        midi,
        key,
        tick_start,
        tick_end,
        tick_start_f,
        tick_end_f,
        trk_first,
        trk_last,
        track_visible,
        hidden_notes,
        summary_block,
        merge_gap_ticks,
    );
    out.extend(notes);
}

/// 与 [`build_notes_culled_in_window_for_key`] 相同，但一次并行重建给定的一组
/// 受影响 key，返回 `(key, 实例)` 列表；与整层构建共用 rayon 池，避免全曲
/// 窗口下逐 key 串行扫描拖长调用线程。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub fn build_notes_culled_in_window_for_keys(
    keys: &[u8],
    midi: &dyn NoteSource,
    tick_start_f: f64,
    tick_end_f: f64,
    track_range: (usize, usize),
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
    summary_block: Option<u32>,
    merge_gap_ticks: u32,
) -> Vec<(u8, Vec<NoteInstance>)> {
    keys.par_iter()
        .copied()
        .map(|key| {
            let mut notes = Vec::new();
            build_notes_culled_in_window_for_key(
                &mut notes,
                midi,
                key,
                tick_start_f,
                tick_end_f,
                track_range,
                track_visible,
                hidden_notes,
                summary_block,
                merge_gap_ticks,
            );
            (key, notes)
        })
        .collect()
}

#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
fn build_notes_culled_range(
    out: &mut Vec<NoteInstance>,
    midi: &dyn NoteSource,
    view: &ArrangementView,
    tick_start_f: f64,
    tick_end_f: f64,
    track_range: (usize, usize),
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
    cancel: Option<&AtomicBool>,
) -> ArrNoteBuildStats {
    let ppu = view.base.pixels_per_tick as f32;
    let tick_start = tick_start_f.max(0.0) as u32;
    let tick_end = tick_end_f.max(tick_start_f + 1.0) as u32;
    let (trk_first, trk_last) = track_range;
    let merge_gap_ticks = (1.0 / ppu).ceil() as u32;

    // 隐藏集合非空时无法把按音符的过滤施加到聚合段上（一个段包含多个
    // 音符，无法从 min/max 包络里减掉其中一个），因此回退原始层保证
    // 拖拽 ghost 的正确性。摘要是模型级数据，不因拖拽而重建。
    let summary_block = if hidden_notes.is_empty_hidden() {
        crate::pianoroll::select_summary_level(ppu)
            .map(|i| crate::pianoroll::SUMMARY_BLOCK_TICKS[i])
    } else {
        None
    };

    let summary_ns = AtomicU64::new(0);
    let raw_ns = AtomicU64::new(0);
    let summary_segments = AtomicU64::new(0);
    let raw_candidates = AtomicU64::new(0);
    #[cfg(feature = "tracy")]
    let trace = ArrBuildTrace::new();
    #[cfg(feature = "tracy")]
    let collect_started = Instant::now();
    let key_instances: Vec<Vec<NoteInstance>> = (0u8..=yinhe_types::MAX_KEY)
        .into_par_iter()
        .filter_map(|key| {
            if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                return None;
            }
            let (notes, metrics) = build_key_culled_in_range(
                midi,
                key,
                tick_start,
                tick_end,
                tick_start_f,
                tick_end_f,
                trk_first,
                trk_last,
                track_visible,
                hidden_notes,
                summary_block,
                merge_gap_ticks,
            );
            summary_ns.fetch_add(metrics.summary_ns, Ordering::Relaxed);
            raw_ns.fetch_add(metrics.raw_ns, Ordering::Relaxed);
            summary_segments.fetch_add(metrics.summary.segments, Ordering::Relaxed);
            raw_candidates.fetch_add(metrics.raw_candidates, Ordering::Relaxed);
            #[cfg(feature = "tracy")]
            {
                trace.add_summary(metrics.summary);
                trace
                    .merge_finish_ns
                    .fetch_add(metrics.finish_ns, Ordering::Relaxed);
            }
            (!notes.is_empty()).then_some(notes)
        })
        .collect();

    #[cfg(feature = "tracy")]
    let collect_wall_ms = collect_started.elapsed().as_secs_f64() * 1000.0;
    #[cfg(feature = "tracy")]
    let flatten_started = Instant::now();
    let emitted = key_instances.iter().map(|v| v.len() as u64).sum();
    out.extend(key_instances.into_iter().flatten());
    #[cfg(feature = "tracy")]
    {
        let flatten_wall_ms = flatten_started.elapsed().as_secs_f64() * 1000.0;
        let ns_ms = |v: &AtomicU64| v.load(Ordering::Relaxed) as f64 / 1_000_000.0;
        tracy_client::plot!("AR collect wall ms", collect_wall_ms);
        tracy_client::plot!("AR flatten wall ms", flatten_wall_ms);
        tracy_client::plot!("AR summary alloc cpu ms", ns_ms(&trace.summary_alloc_ns));
        tracy_client::plot!("AR summary first cpu ms", ns_ms(&trace.summary_first_ns));
        tracy_client::plot!("AR summary second cpu ms", ns_ms(&trace.summary_second_ns));
        tracy_client::plot!("AR summary flush cpu ms", ns_ms(&trace.summary_flush_ns));
        tracy_client::plot!("AR merge finish cpu ms", ns_ms(&trace.merge_finish_ns));
        tracy_client::plot!(
            "AR summary first notes",
            trace.summary_first_candidates.load(Ordering::Relaxed) as f64
        );
        tracy_client::plot!(
            "AR summary first visible",
            trace.summary_first_visible.load(Ordering::Relaxed) as f64
        );
        tracy_client::plot!(
            "AR summary second notes",
            trace.summary_second_candidates.load(Ordering::Relaxed) as f64
        );
        tracy_client::plot!(
            "AR summary second visible",
            trace.summary_second_visible.load(Ordering::Relaxed) as f64
        );
    }
    ArrNoteBuildStats {
        summary_ms: summary_ns.load(Ordering::Relaxed) as f64 / 1_000_000.0,
        raw_ms: raw_ns.load(Ordering::Relaxed) as f64 / 1_000_000.0,
        summary_segments: summary_segments.load(Ordering::Relaxed),
        raw_candidates: raw_candidates.load(Ordering::Relaxed),
        emitted,
    }
}

/// Build ghost note instances for move-drag preview (layer 3, no cache).
///
/// 与固定层采用相同的子像素合并、tick/track 视口裁剪、track_visible 过滤，
/// 输出统一带 `GHOST_BIT`、vel=127。
///
/// `ghost_notes`：`(start_tick, end_tick, key, track)`，会被原地按
/// (key, track, start_tick) 排序以供合并。
pub fn build_ghost_notes(
    out: &mut Vec<NoteInstance>,
    ghost_notes: &mut [(u32, u32, u8, u16)],
    w: f32,
    view: &ArrangementView,
    track_range: (usize, usize),
    track_visible: &[bool],
) {
    if ghost_notes.is_empty() {
        return;
    }
    let ppu = view.base.pixels_per_tick as f32;
    let (tick_start, tick_end) = view.visible_tick_range(w);
    let (trk_first, trk_last) = track_range;
    let merge_gap_ticks = (1.0 / ppu).ceil() as u32;

    // 原地按 (key, track, start_tick) 排序，使同一 (key, track) 连续且升序。
    ghost_notes.sort_by(|a, b| a.2.cmp(&b.2).then(a.3.cmp(&b.3)).then(a.0.cmp(&b.0)));

    // 遍历每个 (key, track) 分组，合并 + 裁剪 + push。
    let mut i = 0;
    while i < ghost_notes.len() {
        let key = ghost_notes[i].2;
        let track = ghost_notes[i].3;
        let mut j = i + 1;
        while j < ghost_notes.len() && ghost_notes[j].2 == key && ghost_notes[j].3 == track {
            j += 1;
        }
        let track_idx = track as usize;
        if track_idx >= trk_first
            && track_idx < trk_last
            && track_visible.get(track_idx).copied().unwrap_or(true)
        {
            emit_ghost_group(
                out,
                ghost_notes[i..j].iter().map(|&(s, e, _, _)| (s, e)),
                key,
                track,
                tick_start,
                tick_end,
                merge_gap_ticks,
            );
        }
        i = j;
    }
}

/// 通道 AR（MIX 主区域）音符实例构建：按「行」分桶 + 子像素合并。
///
/// `track_rows`：每轨道的音符需要绘制的行 id 列表（index = 轨道索引）。
/// 折叠通道 → 该通道全部轨道指向同一合并行（跨轨合并）；展开 → 合并行
/// （变窄总览）+ 各轨道行。输出 `instance.track = 行 id`，shader 用
/// `track_offsets[row]` / `row_heights[row]` 定位、`track_colors[row]` 着色，
/// 因此调用方需按行 id 组织 offsets/heights/colors 三张表。
pub fn build_channel_notes(
    out: &mut Vec<NoteInstance>,
    w: f32,
    midi: &dyn NoteSource,
    view: &ArrangementView,
    track_rows: &[Vec<u16>],
    track_visible: &[bool],
    hidden_notes: &dyn yinhe_types::HiddenFilter,
) {
    let ppu = view.base.pixels_per_tick as f32;
    let (tick_start, tick_end) = view.visible_tick_range(w);
    let merge_gap_ticks = (1.0 / ppu).ceil() as u32;

    let note_instances: Vec<Vec<NoteInstance>> = (0u8..=yinhe_types::MAX_KEY)
        .into_par_iter()
        .filter_map(|key| {
            stacker::maybe_grow(STACK_RED_ZONE, STACK_SIZE, || {
                let notes = midi.key_notes_all_in_range(key, tick_start as u32, tick_end as u32);

                // (行 id, start, end, vel)；同一音符展开时可能入多个行。
                let mut entries: Vec<(u16, u32, u32, u8)> = Vec::new();
                for note in notes {
                    if note.start_tick as f64 > tick_end {
                        break;
                    }
                    if (note.end_tick as f64) < tick_start {
                        continue;
                    }
                    let ti = note.track as usize;
                    if !track_visible.get(ti).copied().unwrap_or(true) {
                        continue;
                    }
                    if hidden_notes.is_hidden(&note, key) {
                        continue;
                    }
                    let Some(rows) = track_rows.get(ti) else {
                        continue;
                    };
                    for &row in rows {
                        entries.push((row, note.start_tick, note.end_tick, note.velocity));
                    }
                }
                if entries.is_empty() {
                    return None;
                }
                // 按 (行, start) 排序：合并桶内条目相邻且升序。
                entries.sort_unstable_by_key(|e| (e.0, e.1));

                let mut local = Vec::new();
                let mut i = 0;
                while i < entries.len() {
                    let row = entries[i].0;
                    let mut state: Option<(u32, u32, u8)> = None;
                    while i < entries.len() && entries[i].0 == row {
                        let (_, s, e, v) = entries[i];
                        match state {
                            None => state = Some((s, e, v)),
                            Some((ms, me, mv)) => {
                                if s <= me + merge_gap_ticks {
                                    state = Some((ms, me.max(e), mv.max(v)));
                                } else {
                                    flush_row_entry(
                                        &mut local, ms, me, mv, key, row, tick_start, tick_end,
                                    );
                                    state = Some((s, e, v));
                                }
                            }
                        }
                        i += 1;
                    }
                    if let Some((ms, me, mv)) = state {
                        flush_row_entry(&mut local, ms, me, mv, key, row, tick_start, tick_end);
                    }
                }
                if local.is_empty() { None } else { Some(local) }
            })
        })
        .collect();

    out.extend(note_instances.into_iter().flatten());
}

/// 单个已合并条目的裁剪 + push（行 id 直通为 instance.track）。
#[allow(clippy::too_many_arguments)]
fn flush_row_entry(
    out: &mut Vec<NoteInstance>,
    start: u32,
    end: u32,
    vel: u8,
    key: u8,
    row: u16,
    tick_start: f64,
    tick_end: f64,
) {
    let s = (start as f64).max(tick_start) as u32;
    let e = (end as f64).min(tick_end).max(start as f64) as u32;
    if s >= e {
        return;
    }
    out.push(NoteInstance {
        start_tick: s,
        end_tick: e,
        packed: NoteInstance::pack(key, row, vel),
    });
}

/// 通道 AR 拖拽 ghost 实例构建（layer 1，无缓存）。
///
/// `ghost_notes`：`(start_tick, end_tick, key, 行 id)`，会被原地按
/// `(key, 行 id, start_tick)` 排序以供合并。vel 恒为 127（原色），统一带 GHOST_BIT。
/// 行可画性与轨道可见性由调用方在收集 ghost 时已过滤，这里不再过 `track_visible`。
pub fn build_channel_ghost_notes(
    out: &mut Vec<NoteInstance>,
    ghost_notes: &mut [(u32, u32, u8, u16)],
    w: f32,
    view: &ArrangementView,
) {
    if ghost_notes.is_empty() {
        return;
    }
    let ppu = view.base.pixels_per_tick as f32;
    let (tick_start, tick_end) = view.visible_tick_range(w);
    let merge_gap_ticks = (1.0 / ppu).ceil() as u32;

    ghost_notes.sort_by(|a, b| a.2.cmp(&b.2).then(a.3.cmp(&b.3)).then(a.0.cmp(&b.0)));

    let mut i = 0;
    while i < ghost_notes.len() {
        let key = ghost_notes[i].2;
        let row = ghost_notes[i].3;
        let mut j = i + 1;
        while j < ghost_notes.len() && ghost_notes[j].2 == key && ghost_notes[j].3 == row {
            j += 1;
        }
        emit_ghost_group(
            out,
            ghost_notes[i..j].iter().map(|&(s, e, _, _)| (s, e)),
            key,
            row,
            tick_start,
            tick_end,
            merge_gap_ticks,
        );
        i = j;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_test_helpers::make_midi;

    /// 回归测试：a0f4492 曾用 `notes.next()?` 做非空检查，把 range 内第一个
    /// 音符吞掉（每个 key 的可见首音符永远不渲染 → 视觉丢音符、跨轨道）。
    #[test]
    fn build_notes_keeps_first_note_of_range() {
        let midi = make_midi(vec![
            (60, 0, 100, 0, 100),
            (60, 200, 300, 0, 100),
            (60, 400, 500, 0, 100),
        ]);
        let view = ArrangementView::default();
        let mut out = Vec::new();
        build_notes(
            &mut out,
            2000.0,
            &midi,
            &view,
            (0, 1),
            &[true],
            &HashSet::new(),
        );
        let starts: Vec<u32> = out.iter().map(|n| n.start_tick).collect();
        assert!(starts.contains(&0), "range 内第一个音符被吞: {starts:?}");
        assert_eq!(out.len(), 3, "3 个音符都应被构建: {starts:?}");
    }

    #[test]
    fn build_notes_culled_only_emits_visible_range() {
        let midi = make_midi(vec![
            (60, 0, 100, 0, 100),
            (60, 900, 950, 0, 100),
            (60, 1500, 1600, 0, 100),
        ]);
        let mut view = ArrangementView::default();
        view.base.pixels_per_tick = 1.0;
        view.base.scroll_x = 800.0;
        let mut out = Vec::new();
        build_notes_culled(
            &mut out,
            400.0,
            &midi,
            &view,
            (0, 1),
            &[true],
            &HashSet::new(),
        );
        let starts: Vec<u32> = out.iter().map(|n| n.start_tick).collect();
        assert_eq!(starts, vec![900], "只应产出视口 800..1200 内的音符");
    }

    #[test]
    fn plan_arr_window_is_stable_within_prefetch_and_contains_view() {
        let mut view = ArrangementView::default();
        view.base.pixels_per_tick = 0.1;
        view.base.left_panel_width = 0.0;
        view.base.scroll_x = 1500.0;
        let (lo, hi) = view.visible_tick_range(2000.0);
        let (w0, w1) = plan_arr_window(&view, 2000.0);
        assert!(w0 <= lo && w1 >= hi, "预取窗口必须覆盖当前可见范围");
        let before = (w0.to_bits(), w1.to_bits());
        // 滚动 1 像素（10 tick）仍在同一预取窗口内，缓存键不应抖动。
        view.base.scroll_x += 1.0;
        let (w0s, w1s) = plan_arr_window(&view, 2000.0);
        assert_eq!((w0s.to_bits(), w1s.to_bits()), before);
        // 滚动超过整屏跨度后窗口才切换。
        view.base.scroll_x += 20_000.0;
        let (w0f, w1f) = plan_arr_window(&view, 2000.0);
        assert_ne!((w0f.to_bits(), w1f.to_bits()), before);
        let (lo2, hi2) = view.visible_tick_range(2000.0);
        assert!(w0f <= lo2 && w1f >= hi2);
    }

    #[test]
    fn plan_arr_window_quantizes_endpoints_against_f64_jitter() {
        let mut view = ArrangementView::default();
        view.base.pixels_per_tick = 0.069396;
        view.base.left_panel_width = 0.0;
        view.base.scroll_x = 1_234_567.891;
        let (w0, w1) = plan_arr_window(&view, 1280.0);
        assert_eq!(
            w0,
            w0.floor(),
            "窗口端点应为整数 tick，避免 f64 末位抖动进缓存键"
        );
        assert_eq!(w1, w1.floor());
        let before = (w0.to_bits(), w1.to_bits());
        // 1 像素内亚像素滚动不应改变对齐后的窗口端点。
        for _ in 0..8 {
            view.base.scroll_x -= 0.1;
            let (a, b) = plan_arr_window(&view, 1280.0);
            assert_eq!((a.to_bits(), b.to_bits()), before);
        }
    }

    #[test]
    fn culled_window_prefetches_notes_before_they_enter_viewport() {
        let midi = make_midi(vec![(60, 1100, 1150, 0, 100), (60, 2900, 2950, 0, 100)]);
        let mut view = ArrangementView::default();
        view.base.pixels_per_tick = 0.1;
        view.base.left_panel_width = 0.0;
        view.base.scroll_x = 950.0; // visible [9500,11500)
        let (win_lo, win_hi) = plan_arr_window(&view, 2000.0);
        let mut out = Vec::new();
        build_notes_culled_in_window(
            &mut out,
            &midi,
            &view,
            win_lo,
            win_hi,
            (0, 1),
            &[true],
            &HashSet::new(),
        );
        let starts: Vec<u32> = out.iter().map(|n| n.start_tick()).collect();
        assert!(
            starts.contains(&1100) && starts.contains(&2900),
            "预取窗口应包含屏幕外即将滚入的音符: {starts:?} window=[{win_lo},{win_hi}]"
        );
    }

    /// 回归：AR 的 LOD 摘要必须按 (track, block) 分组，不能复用 PR 的
    /// 「每块选一个主导轨」语义，否则同音高、同时间块的其余轨道会消失。
    #[test]
    fn culled_lod_summary_preserves_each_track() {
        let mut notes = Vec::new();
        for i in 0..100u32 {
            notes.push((60u8, i * 30, i * 30 + 25, 0u16, 100u8));
        }
        for i in 0..50u32 {
            notes.push((60, i * 60, i * 60 + 40, 1, 90));
        }
        for i in 0..30u32 {
            notes.push((60, i * 80, i * 80 + 60, 2, 80));
        }
        for i in 0..20u32 {
            notes.push((60, i * 100, i * 100 + 80, 3, 70));
        }
        let midi = make_midi(notes);
        let mut view = ArrangementView::default();
        view.base.pixels_per_tick = 0.0005; // 4096 tick 摘要档
        view.base.scroll_x = 0.0;
        view.base.left_panel_width = 0.0;
        assert!(crate::pianoroll::select_summary_level(0.0005).is_some());
        let mut out = Vec::new();
        build_notes_culled(
            &mut out,
            2000.0,
            &midi,
            &view,
            (0, 4),
            &[true, true, true, true],
            &HashSet::new(),
        );
        let mut tracks: Vec<u16> = out.iter().map(|n| n.track()).collect();
        tracks.sort_unstable();
        tracks.dedup();
        assert_eq!(
            tracks,
            vec![0, 1, 2, 3],
            "同块同音高的四条轨道都必须保留摘要段: {out:?}"
        );
        // 各轨聚合包络仍覆盖自己的音符，力度取段内最大值。
        for (track, max_end, max_vel) in [
            (0u16, 2995u32, 100u8),
            (1, 2980, 90),
            (2, 2380, 80),
            (3, 1980, 70),
        ] {
            let seg = out
                .iter()
                .find(|n| n.track() == track)
                .unwrap_or_else(|| panic!("缺少轨道 {track}: {out:?}"));
            assert_eq!(seg.start_tick(), 0);
            assert_eq!(seg.end_tick(), max_end);
            assert_eq!(seg.velocity(), max_vel);
        }
    }

    /// 回归：主导轨在可见轨道范围之外时，旧 PR 摘要会让该块所有音符被
    /// 过滤掉；AR 逐轨摘要仍应输出范围内其他轨道。
    #[test]
    fn culled_lod_summary_keeps_visible_tracks_when_dominant_outside_range() {
        let mut notes = Vec::new();
        for i in 0..100u32 {
            notes.push((60u8, i * 20, i * 20 + 10, 0u16, 100u8));
        }
        for i in 0..20u32 {
            notes.push((60, i * 50, i * 50 + 30, 1, 90));
        }
        for i in 0..10u32 {
            notes.push((60, i * 80, i * 80 + 50, 2, 80));
        }
        let midi = make_midi(notes);
        let mut view = ArrangementView::default();
        view.base.pixels_per_tick = 0.0005;
        view.base.scroll_x = 0.0;
        view.base.left_panel_width = 0.0;
        let mut out = Vec::new();
        build_notes_culled(
            &mut out,
            2000.0,
            &midi,
            &view,
            (1, 3),
            &[true, true, true],
            &HashSet::new(),
        );
        let mut tracks: Vec<u16> = out.iter().map(|n| n.track()).collect();
        tracks.sort_unstable();
        tracks.dedup();
        assert_eq!(tracks, vec![1, 2], "轨道 0 主导时不能挤掉轨道 1/2: {out:?}");
    }

    fn packed_track(packed: u32) -> u16 {
        ((packed >> 9) & 0xFFFF) as u16
    }

    fn dense_model() -> yinhe_core::YinModel {
        use yinhe_types::Note;
        let mut model = yinhe_core::YinModel::new_empty_with_16_tracks();
        for i in 0..2000u32 {
            model.insert_note(
                60,
                Note {
                    id: i + 1,
                    start_tick: i * 3,
                    end_tick: i * 3 + 2,
                    velocity: 100,
                    track: 0,
                },
            );
        }
        model.rebuild();
        model
    }

    /// LOD 摘要路径（低倍率）与原始层的整体包络必须一致；不能因为聚合
    /// 丢掉长音符或越界段。
    #[test]
    fn culled_lod_keeps_long_note_visible() {
        use yinhe_types::Note;
        let mut model = yinhe_core::YinModel::new_empty_with_16_tracks();
        model.insert_note(
            60,
            Note {
                id: 1,
                start_tick: 0,
                end_tick: 150_000,
                velocity: 100,
                track: 0,
            },
        );
        model.insert_note(
            61,
            Note {
                id: 2,
                start_tick: 90_000,
                end_tick: 90_100,
                velocity: 100,
                track: 0,
            },
        );
        model.rebuild();

        let mut view = ArrangementView::default();
        view.base.pixels_per_tick = 0.001;
        view.base.scroll_x = 90.0; // 视口从 tick 90000 开始
        view.base.left_panel_width = 0.0;

        let mut out = Vec::new();
        build_notes_culled(
            &mut out,
            100.0,
            &model,
            &view,
            (0, 1),
            &[true],
            &HashSet::new(),
        );
        assert!(
            out.iter()
                .any(|n| n.start_tick <= 90_000 && n.end_tick >= 90_100),
            "跨越视口起点的长音符被 LOD 摘要漏掉: {out:?}"
        );
    }

    /// 隐藏集合非空时必须回退原始层：摘要段是聚合值，无法从中减掉单个音符。
    #[test]
    fn culled_lod_falls_back_to_raw_when_hidden_present() {
        let model = dense_model();
        let mut view = ArrangementView::default();
        view.base.pixels_per_tick = 0.01;
        view.base.left_panel_width = 0.0;

        let mut hidden_probe = HashSet::new();
        hidden_probe.insert((999u16, 0u32, 0u8));
        let mut with_hidden = Vec::new();
        build_notes_culled(
            &mut with_hidden,
            4000.0,
            &model,
            &view,
            (0, 1),
            &[true],
            &hidden_probe,
        );

        let raw = make_midi(
            (0..2000u32)
                .map(|i| (60u8, i * 3, i * 3 + 2, 0u16, 100u8))
                .collect(),
        );
        let mut raw_out = Vec::new();
        build_notes_culled(
            &mut raw_out,
            4000.0,
            &raw,
            &view,
            (0, 1),
            &[true],
            &HashSet::new(),
        );
        assert_eq!(
            with_hidden
                .iter()
                .map(|n| (n.start_tick, n.end_tick))
                .collect::<Vec<_>>(),
            raw_out
                .iter()
                .map(|n| (n.start_tick, n.end_tick))
                .collect::<Vec<_>>(),
            "hidden 非空时应与原始层完全一致"
        );
    }

    /// 折叠通道合并行：两条轨道的音符经同一行 id 跨轨合并（子像素间隙内）。
    #[test]
    fn build_channel_notes_merges_tracks_into_same_row() {
        // ppu 默认 0.08 → merge_gap = ceil(12.5) = 13 tick；间隙 10 ≤ 13 合并。
        let midi = make_midi(vec![(60, 0, 100, 0, 100), (60, 110, 200, 1, 60)]);
        let view = ArrangementView::default();
        let mut out = Vec::new();
        build_channel_notes(
            &mut out,
            2000.0,
            &midi,
            &view,
            &[vec![0], vec![0]],
            &[true, true],
            &HashSet::new(),
        );
        assert_eq!(out.len(), 1, "跨轨子像素间隙应合并为一条: {out:?}");
        assert_eq!(out[0].start_tick, 0);
        assert_eq!(out[0].end_tick, 200);
        assert_eq!(packed_track(out[0].packed), 0, "行 id 应为合并行 0");
        assert_eq!(out[0].velocity(), 100, "合并 vel 取 max");
    }

    /// 展开通道：同一音符复制到「合并行 + 轨道行」；跨轨只在合并行合并。
    #[test]
    fn build_channel_notes_expands_to_track_rows() {
        let midi = make_midi(vec![(60, 0, 100, 0, 100), (60, 0, 100, 1, 80)]);
        let view = ArrangementView::default();
        let mut out = Vec::new();
        build_channel_notes(
            &mut out,
            2000.0,
            &midi,
            &view,
            &[vec![0, 1], vec![0, 2]],
            &[true, true],
            &HashSet::new(),
        );
        let mut rows: Vec<u16> = out.iter().map(|n| packed_track(n.packed)).collect();
        rows.sort_unstable();
        assert_eq!(
            rows,
            vec![0, 1, 2],
            "同一 (key,start) 在合并行合并，轨道行各自一条"
        );
        assert_eq!(out.len(), 3);
    }

    /// hidden_notes 与 track_visible 过滤对合并行同样生效。
    #[test]
    fn build_channel_notes_respects_filters() {
        let midi = make_midi(vec![(60, 0, 100, 0, 100), (61, 0, 100, 1, 100)]);
        let view = ArrangementView::default();
        let mut hidden = HashSet::new();
        hidden.insert((0u16, 0u32, 60u8));
        let mut out = Vec::new();
        build_channel_notes(
            &mut out,
            2000.0,
            &midi,
            &view,
            &[vec![0], vec![0]],
            &[true, false],
            &hidden,
        );
        assert!(out.is_empty(), "轨道 0 被 hidden、轨道 1 不可见 → 无实例");
    }

    /// 区域生成音符在两套 AR 构建路径（摘要优先 / 原始层回退 / 通道行）都出现。
    #[test]
    fn arrangement_includes_region_notes_in_summary_and_raw_paths() {
        use std::sync::Arc;
        use yinhe_core::{NoteEvent, ProjectMeta, TrackData, YinModel};
        use yinhe_types::{MirinaeRegion, Region, RegionId};

        let mut model = YinModel {
            tracks: vec![
                Arc::new(TrackData::new(0, 0)),
                Arc::new(TrackData::new(0, 1)),
            ],
            meta: ProjectMeta {
                ppq: 480,
                ..Default::default()
            },
            ..Default::default()
        };
        model.load_track_notes(vec![
            vec![NoteEvent {
                id: 0,
                start_tick: 120,
                end_tick: 240,
                key: 60,
                velocity: 50,
            }],
            Vec::new(),
        ]);
        model.rebuild();
        let geometry = Region::swept_line((0.0, 62.0), (480.0, 64.0), 120.0);
        let slots = geometry.note_slots(480);
        assert!(model.insert_region(MirinaeRegion::new(RegionId(1), 1, geometry, 90)));
        model.bump_region_revision();
        model.rebuild_region_stats();
        assert_eq!(model.region_note_count as usize, slots.len());

        let view = ArrangementView::default();
        let tv = [true, true];
        let hidden = HashSet::new();
        let mut cached = Vec::new();
        build_notes_culled(&mut cached, 2000.0, &model, &view, (0, 2), &tv, &hidden);
        assert!(
            cached
                .iter()
                .any(|n| n.velocity() == 90 && packed_track(n.packed) == 1),
            "AR 摘要路径应包含区域音符: {cached:?}"
        );

        // 非空 hidden 强制回退原始层路径。
        let mut force_raw = HashSet::new();
        force_raw.insert((0u16, 0u32, 255u8));
        let mut raw = Vec::new();
        build_notes_culled(&mut raw, 2000.0, &model, &view, (0, 2), &tv, &force_raw);
        assert!(
            raw.iter()
                .any(|n| n.velocity() == 90 && packed_track(n.packed) == 1),
            "AR 原始层回退路径应包含区域音符: {raw:?}"
        );

        let mut full = Vec::new();
        build_notes(&mut full, 2000.0, &model, &view, (0, 2), &tv, &force_raw);
        assert!(
            full.iter()
                .any(|n| n.velocity() == 90 && packed_track(n.packed) == 1)
        );

        let mut channel = Vec::new();
        build_channel_notes(
            &mut channel,
            2000.0,
            &model,
            &view,
            &[vec![0], vec![1]],
            &tv,
            &force_raw,
        );
        assert!(
            channel
                .iter()
                .any(|n| n.velocity() == 90 && packed_track(n.packed) == 1)
        );
    }

    /// ghost 构建：行 id 直通 + 子像素合并。
    #[test]
    fn build_channel_ghost_notes_merges_per_row() {
        let view = ArrangementView::default();
        let mut ghosts = vec![(150u32, 250u32, 60u8, 3u16), (255, 300, 60, 3)];
        let mut out = Vec::new();
        build_channel_ghost_notes(&mut out, &mut ghosts, 2000.0, &view);
        assert_eq!(out.len(), 1, "同 (key,row) 子像素间隙应合并");
        assert_eq!(packed_track(out[0].packed), 3);
        assert!(out[0].is_ghost(), "ghost 实例统一带 GHOST_BIT");
    }

    /// 高密度区域网格的 AR CPU 路径只生成/输出可见 tick 窗口。
    #[test]
    fn dense_region_grid_culled_only_emits_visible_window() {
        use std::sync::Arc;
        use yinhe_core::{ProjectMeta, TrackData, YinModel};
        use yinhe_types::{MirinaeRegion, Region, RegionGrid, RegionGridAlign, RegionId};

        let mut model = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            meta: ProjectMeta {
                ppq: 480,
                ..Default::default()
            },
            ..Default::default()
        };
        let geometry = Region {
            contours: vec![yinhe_types::Contour {
                anchors: vec![
                    yinhe_types::Anchor::new(0.0, 60.0),
                    yinhe_types::Anchor::new(100_000.0, 60.0),
                    yinhe_types::Anchor::new(100_000.0, 60.0),
                    yinhe_types::Anchor::new(0.0, 60.0),
                ],
                closed: true,
            }],
        };
        let mut region = MirinaeRegion::new(RegionId(1), 0, geometry, 100);
        region.grid = Some(RegionGrid::new(3, RegionGridAlign::Grid, 0.3));
        assert!(model.insert_region(region));
        model.bump_region_revision();
        model.rebuild_region_stats();

        let mut view = ArrangementView::default();
        view.base.pixels_per_tick = 1.0;
        view.base.scroll_x = 50_000.0;
        let mut out = Vec::new();
        build_notes_culled(
            &mut out,
            1000.0,
            &model,
            &view,
            (0, 1),
            &[true],
            &HashSet::new(),
        );
        assert!(
            (300..=400).contains(&out.len()),
            "只应输出 1000 tick 可见窗口内的网格音符: {}",
            out.len()
        );
        assert!(
            out.iter()
                .all(|n| n.start_tick() >= 50_000 && n.start_tick() < 51_000)
        );
    }
}
