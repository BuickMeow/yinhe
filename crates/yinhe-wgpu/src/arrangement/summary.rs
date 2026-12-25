//! AR 专用的按轨道 LOD 摘要窗口构建。
//!
//! AR 每条轨道占独立行，不能复用 PR 的「按 key/块选主导轨」摘要语义；
//! 这里按 `(key, track, start_tick / block_ticks)` 在查询窗口涉及的完整块内
//! 聚合，保持与旧 `KeySummary` 的逐轨摘要一致，同时只生成窗口覆盖到的块，
//! 不物化全曲区域派生内容。

use yinhe_types::NoteSource;

use crate::vertex::NoteInstance;

/// 构建单个 key 在 `[tick_start, tick_end]` 查询窗口内的 AR 逐轨摘要。
///
/// 语义与旧 `KeySummary` 的窗口切片一致：
/// - 按 `(track, start_tick / block_ticks)` 分组；
/// - 每组输出 `[min_start, max_end]` 与最大力度；
/// - 为覆盖跨越视口起点的长音符，块范围从与查询相交的 note 的最小起始块开始；
/// - 只输出与查询区间相交的段（`end >= tick_start && start <= tick_end`）。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub(crate) fn build_key_track_summary_in_range(
    midi: &dyn NoteSource,
    key: u8,
    tick_start: u32,
    tick_end: u32,
    block_ticks: u32,
    trk_first: usize,
    trk_last: usize,
    track_visible: &[bool],
) -> Vec<NoteInstance> {
    let block_ticks = block_ticks.max(1);
    if tick_end <= tick_start || trk_last <= trk_first {
        return Vec::new();
    }

    // 与 PR 摘要相同的窗口块边界：先找与查询相交音符所在块，再纳入完整块。
    let mut first_block: Option<u32> = None;
    let mut last_block: Option<u32> = None;
    for note in midi.key_notes_all_in_range(key, tick_start, tick_end) {
        let block = note.start_tick / block_ticks;
        first_block.get_or_insert(block);
        last_block = Some(block);
    }
    let end_block = tick_end.saturating_sub(1) / block_ticks;
    let lo_block = first_block.unwrap_or(end_block).min(end_block);
    let hi_block = last_block.unwrap_or(end_block).max(end_block);
    let lo_tick = lo_block.saturating_mul(block_ticks);
    let hi_tick = hi_block.saturating_add(1).saturating_mul(block_ticks);

    let bucket_count = trk_last - trk_first;
    let mut acc: Vec<Option<(u32, u32, u8)>> = vec![None; bucket_count];
    let mut touched: Vec<usize> = Vec::new();
    let mut out = Vec::new();
    let mut current_block: Option<u32> = None;

    for note in midi.key_notes_all_start_range(key, lo_tick, hi_tick) {
        let ti = note.track as usize;
        if ti < trk_first || ti >= trk_last {
            continue;
        }
        if !track_visible.get(ti).copied().unwrap_or(true) {
            continue;
        }
        let block = note.start_tick / block_ticks;
        if let Some(cur) = current_block
            && cur != block
        {
            flush_block(
                key,
                trk_first,
                tick_start,
                tick_end,
                &mut acc,
                &mut touched,
                &mut out,
            );
        }
        current_block = Some(block);
        let bi = ti - trk_first;
        match &mut acc[bi] {
            Some((start, end, velocity)) => {
                *start = (*start).min(note.start_tick);
                *end = (*end).max(note.end_tick);
                *velocity = (*velocity).max(note.velocity);
            }
            slot @ None => {
                *slot = Some((note.start_tick, note.end_tick, note.velocity));
                touched.push(bi);
            }
        }
    }
    if current_block.is_some() {
        flush_block(
            key,
            trk_first,
            tick_start,
            tick_end,
            &mut acc,
            &mut touched,
            &mut out,
        );
    }
    out
}

#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
fn flush_block(
    key: u8,
    trk_first: usize,
    tick_start: u32,
    tick_end: u32,
    acc: &mut [Option<(u32, u32, u8)>],
    touched: &mut Vec<usize>,
    out: &mut Vec<NoteInstance>,
) {
    touched.sort_unstable();
    for &bi in touched.iter() {
        let Some((start, end, velocity)) = acc[bi].take() else {
            continue;
        };
        if end < tick_start || start > tick_end {
            continue;
        }
        out.push(NoteInstance {
            start_tick: start,
            end_tick: end,
            packed: NoteInstance::pack(key, (trk_first + bi) as u16, velocity),
        });
    }
    touched.clear();
}
