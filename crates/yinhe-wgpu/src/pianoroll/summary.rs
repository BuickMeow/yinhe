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

use std::collections::HashMap;

use rayon::prelude::*;
use yinhe_types::{KEY_COUNT, NoteSource};

use crate::vertex::NoteInstance;
/// 摘要档位（tick 块宽），由大到小，取 2 的幂，最细 16。
///
/// 档位间隔 4 倍（262144/65536/16384/4096/1024/256/64/16）：块宽落在
/// (1, 4] px，缩放时在相邻档之间切换。
///
/// 范围依据：
/// - 最粗 262144：ppu 最小值 0.00001（view 缩放 clamp）下
///   `262144 × 0.00001 ≈ 2.62px`，满足 `block × ppu ≤ SUMMARY_MAX_PX`；
/// - 最细 16：更细的档段数会趋近音符数（摘要退化成原始数据），
///   且它们生效的缩放区间原始层本来只有几十万可见音符（几 ms），
///   收益为零还吃显存，因此删除。
pub const SUMMARY_BLOCK_TICKS: [u32; 8] = [262144, 65536, 16384, 4096, 1024, 256, 64, 16];
/// 摘要块在屏幕上的最大像素宽。块内空隙 ≤ 该宽度时被合并不可见。
pub const SUMMARY_MAX_PX: f32 = 4.0;

/// 根据 ppu 选择摘要档位索引（`None` = 用原始音符层）。
///
/// 取满足 `block * ppu <= SUMMARY_MAX_PX` 的最大 block（列表从大到小，
/// 第一个满足即最大）；无满足项时返回 None（此时可见音符数本来就不大）。
pub fn select_summary_level(ppu: f32) -> Option<usize> {
    if !ppu.is_finite() || ppu <= 0.0 {
        return None;
    }
    SUMMARY_BLOCK_TICKS
        .iter()
        .position(|&block| block as f32 * ppu <= SUMMARY_MAX_PX)
}

/// 块内 track 计数取主导（次数最多；并列取 track 索引最小）。
fn dominant_track(counts: &HashMap<u16, u32>) -> u16 {
    let mut best = (u16::MAX, 0u32);
    for (&track, &n) in counts {
        if n > best.1 || (n == best.1 && track < best.0) {
            best = (track, n);
        }
    }
    best.0
}

/// 把单个 key 的音符（按 start_tick 升序）聚合为摘要段。
///
/// 输出同样按 start_tick 升序：块按 tick 递增，块内取 min_start 作为段起点，
/// 因此段起点随块严格递增。
pub fn build_key_summary(key: u8, notes: &[NoteInstance], block_ticks: u32) -> Vec<NoteInstance> {
    if notes.is_empty() {
        return Vec::new();
    }
    let block_ticks = block_ticks.max(1);
    let mut out = Vec::new();
    let mut counts: HashMap<u16, u32> = HashMap::new();
    let mut i = 0;
    while i < notes.len() {
        let block = notes[i].start_tick / block_ticks;
        let mut min_s = notes[i].start_tick;
        let mut max_e = notes[i].end_tick;
        let mut max_vel = 0u8;
        counts.clear();
        while i < notes.len() && notes[i].start_tick / block_ticks == block {
            let note = &notes[i];
            min_s = min_s.min(note.start_tick);
            max_e = max_e.max(note.end_tick);
            max_vel = max_vel.max(note.velocity());
            *counts.entry(note.track()).or_insert(0) += 1;
            i += 1;
        }
        out.push(NoteInstance {
            start_tick: min_s,
            end_tick: max_e,
            // 段力度 = 段内最大值：哑音段自然为 1（最浅），响音段取最响者，
            // 无需区分「可听/哑音」的特殊判断。
            packed: NoteInstance::pack(key, dominant_track(&counts), max_vel),
        });
    }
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
    let block_ticks = block_ticks.max(1);
    let mut out = Vec::new();
    let mut counts: HashMap<u16, u32> = HashMap::new();
    let mut state: Option<(u32, u32, u32, u8)> = None; // (block, min_s, max_e, max_vel)
    for note in midi.key_notes_in_range(key, tick_start, tick_end) {
        if note.start_tick > tick_end {
            break;
        }
        if note.end_tick < tick_start {
            continue;
        }
        if !track_visible
            .get(note.track as usize)
            .copied()
            .unwrap_or(true)
        {
            continue;
        }
        if hidden_notes.is_hidden(&note, key) {
            continue;
        }
        let block = note.start_tick / block_ticks;
        match state {
            Some((b, min_s, max_e, max_vel)) if b == block => {
                state = Some((
                    b,
                    min_s.min(note.start_tick),
                    max_e.max(note.end_tick),
                    max_vel.max(note.velocity),
                ));
                *counts.entry(note.track).or_insert(0) += 1;
            }
            Some((b, min_s, max_e, max_vel)) => {
                out.push(NoteInstance {
                    start_tick: min_s,
                    end_tick: max_e,
                    packed: NoteInstance::pack(key, dominant_track(&counts), max_vel),
                });
                counts.clear();
                counts.insert(note.track, 1);
                state = Some((block, note.start_tick, note.end_tick, note.velocity));
                let _ = b;
            }
            None => {
                counts.clear();
                counts.insert(note.track, 1);
                state = Some((block, note.start_tick, note.end_tick, note.velocity));
            }
        }
    }
    if let Some((_, min_s, max_e, max_vel)) = state {
        out.push(NoteInstance {
            start_tick: min_s,
            end_tick: max_e,
            packed: NoteInstance::pack(key, dominant_track(&counts), max_vel),
        });
    }
    out
}

/// 全量构建：`offsets` 把 `notes` 切成 per-key 段，逐 key 聚合。
pub fn build_summary(
    notes: &[NoteInstance],
    offsets: &[u32; KEY_COUNT + 1],
    block_ticks: u32,
) -> (Vec<NoteInstance>, [u32; KEY_COUNT + 1]) {
    let buckets: Vec<Vec<NoteInstance>> = (0..KEY_COUNT)
        .into_par_iter()
        .map(|key| {
            let start = offsets[key] as usize;
            let end = offsets[key + 1] as usize;
            build_key_summary(key as u8, &notes[start..end], block_ticks)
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
        let block = |ppu: f32| select_summary_level(ppu).map(|i| SUMMARY_BLOCK_TICKS[i]);
        assert_eq!(block(0.00001), Some(262144));
        assert_eq!(block(0.00002), Some(65536));
        assert_eq!(block(0.0001), Some(16384));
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
