use std::sync::Arc;

use crate::{KeySummary, NoteBucket, NoteRangeIter, TimeSigEvent};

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
}
