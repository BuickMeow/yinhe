//! AR 专用的按轨道 LOD 摘要窗口构建。
//!
//! AR 每条轨道占独立行，不能复用 PR 的「按 key/块选主导轨」摘要语义；
//! 这里按 `(key, track, start_tick / block_ticks)` 在查询窗口涉及的完整块内
//! 聚合，保持与旧 `KeySummary` 的逐轨摘要一致，同时只生成窗口覆盖到的块，
//! 不物化全曲区域派生内容。

use yinhe_types::NoteSource;

#[cfg(test)]
use crate::vertex::NoteInstance;

/// P0.1 Tracy 诊断：单 key 摘要构建的耗时与遍历规模（仅 tracy 构建启用计时）。
#[cfg_attr(not(feature = "tracy"), allow(dead_code))]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SummaryRangeStats {
    pub alloc_ns: u64,
    pub first_ns: u64,
    pub second_ns: u64,
    pub flush_ns: u64,
    pub first_candidates: u64,
    pub first_visible: u64,
    pub second_candidates: u64,
    pub second_visible: u64,
    pub segments: u64,
}

/// 构建单个 key 在 `[tick_start, tick_end]` 查询窗口内的 AR 逐轨摘要。
///
/// 语义与旧 `KeySummary` 的窗口切片一致：
/// - 按 `(track, start_tick / block_ticks)` 分组；
/// - 每组输出 `[min_start, max_end]` 与最大力度；
/// - 为覆盖跨越视口起点的长音符，块范围从与查询相交的 note 的最小起始块开始；
/// - 只输出与查询区间相交的段（`end >= tick_start && start <= tick_end`）。
#[cfg(test)]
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
    let mut out = Vec::new();
    let mut stats = SummaryRangeStats::default();
    stream_key_track_summary_in_range(
        midi,
        key,
        tick_start,
        tick_end,
        block_ticks,
        trk_first,
        trk_last,
        track_visible,
        |bi, start, end, velocity| {
            out.push(NoteInstance {
                start_tick: start,
                end_tick: end,
                packed: NoteInstance::pack(key, (trk_first + bi) as u16, velocity),
            });
        },
        &mut stats,
    );
    out
}

/// 流式构建单个 key 的 AR 逐轨摘要：完成一个摘要块即直接交给调用方合并，
/// 不再先物化整窗的 `Vec<NoteInstance>`。
///
/// 回调顺序与旧中间 Vec 一致：按块升序、块内按可见轨道下标升序；
/// 回调参数 `(相对可见轨道下标, start_tick, end_tick, max_velocity)`。
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub(crate) fn stream_key_track_summary_in_range<F>(
    midi: &dyn NoteSource,
    key: u8,
    tick_start: u32,
    tick_end: u32,
    block_ticks: u32,
    trk_first: usize,
    trk_last: usize,
    track_visible: &[bool],
    mut on_segment: F,
    stats: &mut SummaryRangeStats,
) where
    F: FnMut(usize, u32, u32, u8),
{
    let block_ticks = block_ticks.max(1);
    if tick_end <= tick_start || trk_last <= trk_first {
        return;
    }

    // 与 PR 摘要相同的窗口块边界：先找与查询相交音符所在块，再纳入完整块。
    // 音符按 start_tick 有序，最早一个位于可见轨道且终点不早于查询左界的
    // 音符就决定了 lo_block；找到即可停止，无需扫描整个密集窗口。
    // 更早的块即使存在可见但已结束的音符，也不会产出与窗口相交的段，
    // 因此不影响输出。
    let end_block = tick_end.saturating_sub(1) / block_ticks;
    let mut first_block: Option<u32> = None;
    #[cfg(feature = "tracy")]
    let first_started = std::time::Instant::now();
    for note in midi.key_notes_all_in_range(key, tick_start, tick_end) {
        #[cfg(feature = "tracy")]
        {
            stats.first_candidates += 1;
        }
        if note.end_tick < tick_start {
            continue;
        }
        let ti = note.track as usize;
        if ti < trk_first || ti >= trk_last {
            continue;
        }
        if !track_visible.get(ti).copied().unwrap_or(true) {
            continue;
        }
        #[cfg(feature = "tracy")]
        {
            stats.first_visible += 1;
        }
        first_block = Some((note.start_tick / block_ticks).min(end_block));
        break;
    }
    #[cfg(feature = "tracy")]
    {
        stats.first_ns = first_started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    }
    let Some(lo_block) = first_block else {
        return;
    };
    // 查询内音符起点均 < tick_end，最后一块恒为包含 tick_end-1 的块。
    let hi_block = end_block;
    let lo_tick = lo_block.saturating_mul(block_ticks);
    let hi_tick = hi_block.saturating_add(1).saturating_mul(block_ticks);

    let bucket_count = trk_last - trk_first;
    #[cfg(feature = "tracy")]
    let alloc_started = std::time::Instant::now();
    let mut acc: Vec<Option<(u32, u32, u8)>> = vec![None; bucket_count];
    let mut touched: Vec<usize> = Vec::new();
    #[cfg(feature = "tracy")]
    {
        stats.alloc_ns = alloc_started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    }
    let mut current_block: Option<u32> = None;

    #[cfg(feature = "tracy")]
    let second_started = std::time::Instant::now();
    for note in midi.key_notes_all_start_range(key, lo_tick, hi_tick) {
        #[cfg(feature = "tracy")]
        {
            stats.second_candidates += 1;
        }
        let ti = note.track as usize;
        if ti < trk_first || ti >= trk_last {
            continue;
        }
        if !track_visible.get(ti).copied().unwrap_or(true) {
            continue;
        }
        #[cfg(feature = "tracy")]
        {
            stats.second_visible += 1;
        }
        let block = note.start_tick / block_ticks;
        if let Some(cur) = current_block
            && cur != block
        {
            flush_block(
                tick_start,
                tick_end,
                &mut acc,
                &mut touched,
                stats,
                &mut on_segment,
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
            tick_start,
            tick_end,
            &mut acc,
            &mut touched,
            stats,
            &mut on_segment,
        );
    }
    #[cfg(feature = "tracy")]
    {
        stats.second_ns = second_started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    }
}

fn flush_block<F>(
    tick_start: u32,
    tick_end: u32,
    acc: &mut [Option<(u32, u32, u8)>],
    touched: &mut Vec<usize>,
    stats: &mut SummaryRangeStats,
    on_segment: &mut F,
) where
    F: FnMut(usize, u32, u32, u8),
{
    #[cfg(feature = "tracy")]
    let started = std::time::Instant::now();
    touched.sort_unstable();
    for &bi in touched.iter() {
        let Some((start, end, velocity)) = acc[bi].take() else {
            continue;
        };
        if end < tick_start || start > tick_end {
            continue;
        }
        stats.segments += 1;
        on_segment(bi, start, end, velocity);
    }
    touched.clear();
    #[cfg(feature = "tracy")]
    {
        stats.flush_ns = stats
            .flush_ns
            .saturating_add(started.elapsed().as_nanos().min(u64::MAX as u128) as u64);
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
fn build_key_track_summary_legacy_reference(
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
    let mut first_block: Option<u32> = None;
    let mut last_block: Option<u32> = None;
    let mut any_visible_note = false;
    for note in midi.key_notes_all_in_range(key, tick_start, tick_end) {
        let ti = note.track as usize;
        if ti < trk_first || ti >= trk_last {
            continue;
        }
        if !track_visible.get(ti).copied().unwrap_or(true) {
            continue;
        }
        any_visible_note = true;
        let block = note.start_tick / block_ticks;
        first_block.get_or_insert(block);
        last_block = Some(block);
    }
    if !any_visible_note {
        return Vec::new();
    }
    let end_block = tick_end.saturating_sub(1) / block_ticks;
    let lo_block = first_block.unwrap_or(end_block).min(end_block);
    let hi_block = last_block.unwrap_or(end_block).max(end_block);
    let lo_tick = lo_block.saturating_mul(block_ticks);
    let hi_tick = hi_block.saturating_add(1).saturating_mul(block_ticks);
    let bucket_count = trk_last - trk_first;
    let mut acc: Vec<Option<(u32, u32, u8)>> = vec![None; bucket_count];
    let mut touched = Vec::new();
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
            legacy_flush_block(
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
        legacy_flush_block(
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

#[cfg(test)]
fn legacy_flush_block(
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

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_test_helpers::make_midi;

    #[test]
    fn summary_skips_when_no_visible_track_notes() {
        // 只有 5 号轨有音符，可见范围只有 0..4：第一遍过滤后应直接返回。
        let midi = make_midi(vec![(60u8, 0, 100, 5u16, 100u8), (60, 5000, 5100, 5, 90)]);
        let out = build_key_track_summary_in_range(&midi, 60, 0, 6000, 4096, 0, 4, &[true; 8]);
        assert!(out.is_empty());
        let out = build_key_track_summary_in_range(&midi, 60, 0, 6000, 4096, 0, 8, &[true; 8]);
        assert!(!out.is_empty());
        assert!(out.iter().all(|n| n.track() == 5));
    }

    #[test]
    fn summary_block_range_ignores_out_of_range_track_blocks() {
        // 5 号轨跨两个块，0 号可见轨只在第一个块有音符；输出不应包含第二个块。
        let mut notes = Vec::new();
        for i in 0..100u32 {
            notes.push((60u8, i * 50, i * 50 + 20, 5u16, 100u8));
        }
        notes.push((60, 10, 20, 0, 80));
        let midi = make_midi(notes);
        let out = build_key_track_summary_in_range(&midi, 60, 0, 20_000, 1024, 0, 4, &[true; 8]);
        assert!(
            out.iter().all(|n| n.track() == 0),
            "轨道范围外音符不应生成段: {out:?}"
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].velocity(), 80);
    }
    #[test]
    fn summary_matches_legacy_with_long_expired_and_hidden_track_notes() {
        let mut notes = Vec::new();
        // 隐藏轨/范围外轨在窗口前的密集短音不应改变块起点。
        for i in 0..40u32 {
            notes.push((60u8, i * 10, i * 10 + 3, 0u16, 100u8));
            notes.push((60, i * 10 + 1, i * 10 + 9, 7, 90));
        }
        // 已结束音符 + 跨查询左边界长音 + 同块混合力度。
        notes.push((60, 1200, 1400, 2, 70));
        notes.push((60, 1280, 3000, 2, 100));
        notes.push((60, 1800, 1900, 3, 60));
        notes.push((60, 2048, 2300, 2, 90));
        notes.push((60, 2500, 2600, 5, 80));
        notes.push((60, 4095, 4100, 2, 110));
        notes.push((60, 5000, 5100, 2, 120));
        // 区域外/时间范围外音符。
        notes.push((62, 1500, 1600, 2, 100));
        notes.push((60, 9000, 9100, 2, 100));
        let midi = make_midi(notes);
        let mut rng = 0x1234_5678u64;
        for case in 0..120 {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            let block = [64u32, 256, 1024, 4096][(rng >> 8) as usize % 4];
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            let tick_start = 500 + ((rng >> 16) as u32 % 4500);
            let tick_end = tick_start + 100 + ((rng >> 32) as u32 % 3000);
            let trk_first = ((rng >> 40) as usize) % 4;
            let trk_last = trk_first + 1 + ((rng >> 48) as usize) % (8 - trk_first);
            let visible = match case % 3 {
                0 => vec![true; 8],
                1 => {
                    let mut v = vec![true; 8];
                    v[2] = false;
                    v
                }
                _ => vec![true, false, true, true, true, true, true, true],
            };
            let got = build_key_track_summary_in_range(
                &midi, 60, tick_start, tick_end, block, trk_first, trk_last, &visible,
            );
            let want = build_key_track_summary_legacy_reference(
                &midi, 60, tick_start, tick_end, block, trk_first, trk_last, &visible,
            );
            assert_eq!(
                got, want,
                "case={case} range={tick_start}..{tick_end} block={block} tracks={trk_first}..{trk_last} visible={visible:?}"
            );
        }
    }

    #[test]
    fn summary_returns_empty_without_visible_intersecting_notes() {
        let notes = vec![
            (60u8, 0, 100, 0u16, 100u8),
            (60, 1000, 1100, 1, 90),
            (60, 2000, 2100, 1, 80),
            (60, 3000, 3100, 0, 70),
        ];
        let midi = make_midi(notes);
        assert!(
            build_key_track_summary_in_range(
                &midi,
                60,
                1500,
                2500,
                1024,
                0,
                8,
                &[true, false, true, true, true, true, true, true],
            )
            .is_empty()
        );
        assert!(
            build_key_track_summary_in_range(
                &midi,
                60,
                1500,
                1900,
                1024,
                0,
                8,
                &[true, true, true, true, true, true, true, true],
            )
            .is_empty()
        );
    }
}
