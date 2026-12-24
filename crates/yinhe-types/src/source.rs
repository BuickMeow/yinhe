use std::sync::Arc;

use crate::{
    KeySummary, MergedNoteIter, MergedNoteRangeIter, Note, NoteBucket, NoteCursor, NoteRangeIter,
    TimeSigEvent,
};

/// 合并两路（普通音符 + 区域生成音符）顺序播放时各自独立的桶游标。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MergedNoteCursor {
    pub raw: NoteCursor,
    pub region: NoteCursor,
}

#[inline]
fn note_order(note: &Note) -> (u32, u32, u16, u32) {
    (note.start_tick, note.end_tick, note.track, note.id)
}

pub trait NoteSource: Sync {
    /// All notes for `key`, stored as a chunked sorted sequence.
    ///
    /// Consumers iterate (`iter` / `range`) instead of slicing — the notes
    /// are not contiguous in memory (65536-note chunks).
    fn key_notes(&self, key: u8) -> &NoteBucket;
    fn duration(&self) -> f64;
    fn ticks_per_beat(&self) -> Option<u32> {
        None
    }
    fn tick_at_time(&self, _time: f64) -> Option<f64> {
        None
    }
    /// Total tick length (position of the last note end).
    fn tick_length(&self) -> Option<u64> {
        None
    }
    /// Default time signature (numerator, denominator-power).
    fn time_sig_default(&self) -> (u8, u8) {
        (4, 2) // default 4/4
    }
    /// 工程默认 BPM（conductor 无 Tempo 事件时的回退值）。
    fn default_bpm(&self) -> f32 {
        120.0
    }
    /// Time signature change events, sorted by tick.
    fn time_sig_events(&self) -> &[TimeSigEvent] {
        &[]
    }
    /// Longest note length (in ticks) across the whole song.
    ///
    /// `key_notes_in_range` uses it to tighten the query's left bound from
    /// the song start to `tick_start - max_note_len`. Without it, a viewport
    /// near the end of a 100M-note song would iterate every note from tick 0
    /// every frame (multi-second stalls in the CPU build path).
    ///
    /// May be monotonically non-decreasing (kept when the longest note is
    /// deleted) — a too-large value only widens the returned range slightly,
    /// never drops notes. The default `u32::MAX` = unknown, which makes the
    /// query degenerate to scanning from the song start (safe, just slow).
    fn max_note_len(&self) -> u32 {
        u32::MAX
    }

    /// AR 每条轨道 lane 的纵向音域键数：常规 128，含扩展音域（key ≥ 128）
    /// 音符时为 256。PR 使用自己的 `PitchLayout`，不读这个值。
    fn display_key_count(&self) -> u16 {
        128
    }

    /// 该 key 在指定块宽下的 LOD 摘要。
    ///
    /// 返回 `None` 表示数据源不提供摘要（调用方回退原始层）。实现方可以
    /// 在内部按 `(block_ticks, 内容 revision)` 缓存，但摘要必须是模型内容的
    /// 派生表示，不能依赖滚动位置。
    fn key_summary(&self, _key: u8, _block_ticks: u32) -> Option<Arc<KeySummary>> {
        None
    }

    /// Iterate the notes for `key` that may intersect `[tick_start, tick_end]`.
    ///
    /// The right bound is exact (start < tick_end); the left bound is
    /// conservative — it includes every note with `start >= tick_start -
    /// max_note_len`, i.e. anything whose end could still reach `tick_start`.
    /// Callers must still perform their own viewport/pixel culling.
    fn key_notes_in_range(&self, key: u8, tick_start: u32, tick_end: u32) -> NoteRangeIter<'_> {
        let lo = tick_start.saturating_sub(self.max_note_len());
        self.key_notes(key).range(lo, tick_end)
    }

    /// 区域派生内容按 key 的独立版本（GPU 上传计划用来区分区域变化与普通
    /// 音符变化；普通音符编辑不推进它，区域重建会推进受影响 key）。
    fn region_revisions(&self) -> Option<&[u64; crate::KEY_COUNT]> {
        None
    }

    /// 该 key 的区域生成音符桶（只读派生数据）。默认没有区域。
    ///
    /// 编辑、选择、命中只应使用 `key_notes`/`key_notes_in_range` 的权威
    /// 普通音符；渲染、播放、导出等消费最终声音/画面的路径必须走
    /// `key_notes_all` / `key_notes_all_in_range` 合并两路流。
    fn region_notes(&self, _key: u8) -> Option<&NoteBucket> {
        None
    }

    /// 合并普通音符流与区域生成音符流，按 `start_tick` 升序输出全部音符。
    fn key_notes_all(&self, key: u8) -> MergedNoteIter<'_> {
        MergedNoteIter::new(
            self.key_notes(key).iter(),
            self.region_notes(key).map(NoteBucket::iter),
        )
    }

    /// 合并普通音符与区域生成音符范围候选。
    fn key_notes_all_in_range(
        &self,
        key: u8,
        tick_start: u32,
        tick_end: u32,
    ) -> MergedNoteRangeIter<'_> {
        let raw = self.key_notes_in_range(key, tick_start, tick_end);
        let region = self
            .region_notes(key)
            .map(|bucket| bucket.range_including_long(tick_start, tick_end));
        MergedNoteRangeIter::new(raw, region)
    }

    /// 合并两端按起点精确落在 `[lo, hi)` 的音符（摘要按完整块重算用）。
    fn key_notes_all_start_range(&self, key: u8, lo: u32, hi: u32) -> MergedNoteRangeIter<'_> {
        let raw = self.key_notes(key).range(lo, hi);
        let region = self.region_notes(key).map(|bucket| bucket.range(lo, hi));
        MergedNoteRangeIter::new(raw, region)
    }

    /// 合并播放游标：定位到该 key 第一个 `start_tick >= tick` 的音符。
    fn merged_cursor_at(&self, key: u8, tick: u32) -> MergedNoteCursor {
        MergedNoteCursor {
            raw: self.key_notes(key).cursor_at(tick),
            region: self
                .region_notes(key)
                .map_or_else(NoteCursor::default, |bucket| bucket.cursor_at(tick)),
        }
    }

    /// 合并播放游标：定位到该 key 第一个 `start_tick > tick` 的音符。
    fn merged_cursor_after(&self, key: u8, tick: u32) -> MergedNoteCursor {
        MergedNoteCursor {
            raw: self.key_notes(key).cursor_after(tick),
            region: self
                .region_notes(key)
                .map_or_else(NoteCursor::default, |bucket| bucket.cursor_after(tick)),
        }
    }

    /// 读取合并游标当前的下一颗音符（按与 `MergedNoteIter` 相同的稳定顺序），
    /// 返回规范化后的游标和音符引用。
    fn merged_peek(
        &self,
        key: u8,
        mut cursor: MergedNoteCursor,
    ) -> Option<(MergedNoteCursor, &Note)> {
        let raw = self.key_notes(key).peek(cursor.raw);
        let region = self.region_notes(key).and_then(|b| b.peek(cursor.region));
        match (raw, region) {
            (Some((rc, rn)), Some((gc, gn))) => {
                if note_order(rn) <= note_order(gn) {
                    cursor.raw = rc;
                    Some((cursor, rn))
                } else {
                    cursor.region = gc;
                    Some((cursor, gn))
                }
            }
            (Some((rc, rn)), None) => {
                cursor.raw = rc;
                Some((cursor, rn))
            }
            (None, Some((gc, gn))) => {
                cursor.region = gc;
                Some((cursor, gn))
            }
            (None, None) => None,
        }
    }

    /// 前进合并游标一个音符（跳过刚被 `merged_peek` 返回的那一路）。
    fn merged_advance(&self, key: u8, cursor: &mut MergedNoteCursor) {
        let raw_bucket = self.key_notes(key);
        let raw = raw_bucket.peek(cursor.raw);
        let region_bucket = self.region_notes(key);
        let region = region_bucket.and_then(|b| b.peek(cursor.region));
        match (raw, region) {
            (Some((rc, rn)), Some((gc, gn))) => {
                if note_order(rn) <= note_order(gn) {
                    cursor.raw = rc;
                    raw_bucket.advance(&mut cursor.raw);
                } else if let Some(bucket) = region_bucket {
                    cursor.region = gc;
                    bucket.advance(&mut cursor.region);
                }
            }
            (Some((rc, _)), None) => {
                cursor.raw = rc;
                raw_bucket.advance(&mut cursor.raw);
            }
            (None, Some((gc, _))) => {
                if let Some(bucket) = region_bucket {
                    cursor.region = gc;
                    bucket.advance(&mut cursor.region);
                }
            }
            (None, None) => {}
        }
    }
}
