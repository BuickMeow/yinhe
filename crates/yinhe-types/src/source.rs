use crate::{MergedNoteIter, MergedNoteRangeIter, Note, NoteBucket, NoteRangeIter, TimeSigEvent};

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
    /// 音符变化；普通音符编辑不推进它，区域统计同步会推进受影响 key）。
    fn region_revisions(&self) -> Option<&[u64; crate::KEY_COUNT]> {
        None
    }

    /// 追加该 key 与 `[tick_start, tick_end)` 相交的区域生成音符（终点严格
    /// 晚于左界、起点早于右界），按 `(start_tick, end_tick, track, id)` 升序。
    ///
    /// 默认没有区域。实现方必须只生成与窗口相交的部分，不得为了查询窗口
    /// 物化整个区域；返回的生成音符 `id` 固定为 0，`track` 取所属区域轨道。
    fn collect_region_notes_in_range(
        &self,
        _key: u8,
        _tick_start: u32,
        _tick_end: u32,
        _out: &mut Vec<Note>,
    ) {
    }

    /// 追加该 key 中起点落在 `[lo, hi)` 的区域生成音符，顺序同上。
    fn collect_region_notes_start_range(&self, key: u8, lo: u32, hi: u32, out: &mut Vec<Note>) {
        let mut pending = Vec::new();
        self.collect_region_notes_in_range(key, lo, hi, &mut pending);
        out.extend(
            pending
                .into_iter()
                .filter(|n| n.start_tick >= lo && n.start_tick < hi),
        );
    }

    /// 追加该 key 的全部区域生成音符，按 `(start_tick, end_tick, track, id)` 升序。
    fn collect_region_notes(&self, _key: u8, _out: &mut Vec<Note>) {}

    /// 该 key 的区域生成音符总数（统计不物化音符；默认 0）。
    fn region_note_count(&self, _key: u8) -> usize {
        0
    }

    /// 该 key 中 `start_tick < tick` 的区域生成音符数量（默认 0）。
    fn region_notes_before(&self, _key: u8, _tick: u32) -> usize {
        0
    }

    /// 该 key 是否存在区域生成音符（默认按总数判断）。
    fn has_region_notes(&self, key: u8) -> bool {
        self.region_note_count(key) > 0
    }
    /// 查询哪些音高桶包含给定轨道集合的音符（用于可见轨优先加载/切轨增量）。
    /// `out` 必须预先清零或由实现重置；返回 false 表示该来源无法精确查询
    /// （调用方保守按全部 key 处理）。
    fn tracks_key_presence(&self, tracks: &[u16], out: &mut [bool; crate::KEY_COUNT]) -> bool {
        if !tracks.is_empty() {
            out.fill(true);
        }
        false
    }

    /// 合并普通音符流与区域生成音符流，按 `start_tick` 升序输出全部音符。
    ///
    /// 区域部分由 `collect_region_notes` 生成并拥有；需要窗口的消费方应走
    /// `key_notes_all_in_range` / `key_notes_all_start_range`，避免全曲生成。
    fn key_notes_all(&self, key: u8) -> MergedNoteIter<'_> {
        let mut region = Vec::new();
        self.collect_region_notes(key, &mut region);
        MergedNoteIter::new(self.key_notes(key).iter(), region)
    }

    /// 合并普通音符与区域生成音符范围候选。
    fn key_notes_all_in_range(
        &self,
        key: u8,
        tick_start: u32,
        tick_end: u32,
    ) -> MergedNoteRangeIter<'_> {
        let raw = self.key_notes_in_range(key, tick_start, tick_end);
        let mut region = Vec::new();
        self.collect_region_notes_in_range(key, tick_start, tick_end, &mut region);
        MergedNoteRangeIter::new(raw, region)
    }

    /// 合并两端按起点精确落在 `[lo, hi)` 的音符（摘要按完整块重算用）。
    fn key_notes_all_start_range(&self, key: u8, lo: u32, hi: u32) -> MergedNoteRangeIter<'_> {
        let raw = self.key_notes(key).range(lo, hi);
        let mut region = Vec::new();
        self.collect_region_notes_start_range(key, lo, hi, &mut region);
        MergedNoteRangeIter::new(raw, region)
    }
}
