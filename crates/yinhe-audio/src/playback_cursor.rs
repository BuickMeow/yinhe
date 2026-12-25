//! 播放音符游标：普通音符借用桶游标，区域生成音符按 tick 窗口增量生成。
//!
//! 音频线程顺序消费整曲时不能把高密度区域一次性物化。区域侧按固定 tick
//! 窗口向 `NoteSource` 请求窗口内的生成音符，缓冲区耗尽才继续下一窗；窗口
//! 只是流式游标状态，不改变模型，也不随编辑留存派生桶。

use yinhe_types::{Note, NoteCursor, NoteSource};

/// 区域播放窗口跨度（tick）。高密度网格下每 key 每窗最多生成该跨度内的
/// 音符；窗口边界不影响事件语义，因为窗口起点严格接着上一窗末尾。
const REGION_WINDOW_TICKS: u32 = 65_536;

#[derive(Debug, Default)]
pub(crate) struct RegionWindowCursor {
    notes: Vec<Note>,
    /// 下一次要消费的下标（测试/诊断读取）。
    pub(crate) idx: usize,
    window_start: u32,
    loaded: bool,
    revision: u64,
}

impl RegionWindowCursor {
    fn reset_at(&mut self, tick: u32, revision: u64) {
        self.notes.clear();
        self.idx = 0;
        self.window_start = tick;
        self.loaded = true;
        self.revision = revision;
    }

    fn ensure(
        &mut self,
        model: &dyn NoteSource,
        key: u8,
        revision: u64,
        current_tick: u32,
        horizon: u32,
    ) {
        if !self.loaded || self.revision != revision {
            self.reset_at(current_tick, revision);
        }
        if !model.has_region_notes(key) {
            return;
        }
        while self.idx >= self.notes.len() && self.window_start < horizon {
            let start = self.window_start;
            let end = start
                .saturating_add(REGION_WINDOW_TICKS)
                .max(start.saturating_add(1));
            self.notes.clear();
            self.idx = 0;
            model.collect_region_notes_start_range(key, start, end, &mut self.notes);
            self.window_start = end;
            if !self.notes.is_empty() {
                break;
            }
        }
    }

    fn peek(&self) -> Option<Note> {
        self.notes.get(self.idx).copied()
    }

    fn advance(&mut self) {
        if self.idx < self.notes.len() {
            self.idx += 1;
        }
    }
}

/// 每 key 的合并播放游标：普通音符桶游标 + 区域窗口游标。
#[derive(Debug, Default)]
pub(crate) struct PlaybackNoteCursor {
    pub(crate) raw: NoteCursor,
    pub(crate) region: RegionWindowCursor,
}

impl PlaybackNoteCursor {
    /// 定位到该 key 第一个 `start_tick >= tick` 的音符。
    pub(crate) fn at(model: &dyn NoteSource, key: u8, tick: u32) -> Self {
        let revision = model
            .region_revisions()
            .map_or(0, |revisions| revisions[key as usize]);
        let mut region = RegionWindowCursor::default();
        region.reset_at(tick, revision);
        Self {
            raw: model.key_notes(key).cursor_at(tick),
            region,
        }
    }

    /// 定位到该 key 第一个 `start_tick > tick` 的音符。
    pub(crate) fn after(model: &dyn NoteSource, key: u8, tick: u32) -> Self {
        Self::at(model, key, tick.saturating_add(1))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MergedSide {
    Raw,
    Region,
}

#[inline]
fn note_order(note: &Note) -> (u32, u32, u16, u32) {
    (note.start_tick, note.end_tick, note.track, note.id)
}

/// 读取合并游标当前的下一颗音符（按 `(start, end, track, id)` 稳定排序），
/// 返回音符与所属流。区域窗口按 `horizon` 向前补窗，但不会越过
/// `block_end_tick` 去物化无关后续音符。
pub(crate) fn peek_merged(
    model: &dyn NoteSource,
    key: u8,
    cursor: &mut PlaybackNoteCursor,
    current_tick: u32,
    horizon: u32,
) -> Option<(Note, MergedSide)> {
    let revision = model
        .region_revisions()
        .map_or(0, |revisions| revisions[key as usize]);
    cursor
        .region
        .ensure(model, key, revision, current_tick, horizon);
    let raw = model.key_notes(key).peek(cursor.raw);
    if let Some((normalized, note)) = raw {
        cursor.raw = normalized;
        let raw_note = *note;
        match cursor.region.peek() {
            Some(region_note) if note_order(&region_note) < note_order(&raw_note) => {
                Some((region_note, MergedSide::Region))
            }
            _ => Some((raw_note, MergedSide::Raw)),
        }
    } else {
        cursor.region.peek().map(|note| (note, MergedSide::Region))
    }
}

/// 前进合并游标一个音符（跳过刚被 `peek_merged` 返回的那一路）。
pub(crate) fn advance_merged(
    model: &dyn NoteSource,
    key: u8,
    cursor: &mut PlaybackNoteCursor,
    side: MergedSide,
) {
    match side {
        MergedSide::Raw => {
            model.key_notes(key).advance(&mut cursor.raw);
        }
        MergedSide::Region => cursor.region.advance(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use yinhe_core::{ProjectMeta, TrackData, YinModel};
    use yinhe_types::{
        Anchor, Contour, MirinaeRegion, Region, RegionGrid, RegionGridAlign, RegionId,
    };

    fn dense_model(len: u32) -> YinModel {
        let mut model = YinModel {
            meta: ProjectMeta {
                ppq: 480,
                ..Default::default()
            },
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        let end = f64::from(len);
        let geometry = Region {
            contours: vec![Contour {
                anchors: vec![
                    Anchor::new(0.0, 60.0),
                    Anchor::new(end, 60.0),
                    Anchor::new(end, 60.0),
                    Anchor::new(0.0, 60.0),
                ],
                closed: true,
            }],
        };
        let mut region = MirinaeRegion::new(RegionId(1), 0, geometry, 100);
        region.grid = Some(RegionGrid::new(1, RegionGridAlign::Grid, 1.0));
        assert!(model.insert_region(region));
        model.bump_region_revision();
        model.rebuild_region_stats();
        assert_eq!(model.region_note_count, len);
        model
    }

    #[test]
    fn playback_cursor_walks_dense_region_across_windows_in_order() {
        let len = 100_000u32;
        let model = dense_model(len);
        let mut cursor = PlaybackNoteCursor::default();
        let mut count = 0u32;
        let mut last_start = None;
        while let Some((note, side)) = peek_merged(&model, 60, &mut cursor, 0, len) {
            assert_eq!(side, MergedSide::Region);
            if let Some(prev) = last_start {
                assert!(prev < note.start_tick, "窗口边界后仍应严格递增");
            }
            last_start = Some(note.start_tick);
            advance_merged(&model, 60, &mut cursor, side);
            count += 1;
            assert!(count <= len, "游标不得重复/循环生成");
        }
        assert_eq!(count, len, "跨多个 65536 窗口应恰好消费全部音符");

        // cursor_at 定位到首音符 >= tick；窗口从目标 tick 开始生成。
        let mut cursor = PlaybackNoteCursor::at(&model, 60, 50_000);
        let (note, side) =
            peek_merged(&model, 60, &mut cursor, 50_000, len).expect("定位后应有音符");
        assert_eq!(note.start_tick, 50_000);
        assert_eq!(side, MergedSide::Region);
        advance_merged(&model, 60, &mut cursor, side);
        let (next, _) = peek_merged(&model, 60, &mut cursor, 50_000, len).expect("下一音符");
        assert_eq!(next.start_tick, 50_001);

        // cursor_after 跳过当前 tick 上的音符。
        let mut cursor = PlaybackNoteCursor::after(&model, 60, 50_000);
        let (next, _) = peek_merged(&model, 60, &mut cursor, 50_000, len).expect("after 后缀");
        assert_eq!(next.start_tick, 50_001);
    }

    /// 性能基准：100 万高密度区域音符经音频播放游标跨窗口顺序消费。
    ///
    /// 运行：`cargo test --release -p yinhe-audio --lib bench_dense_region_playback_cursor -- --ignored --nocapture`
    #[test]
    #[ignore = "性能基准，手动运行"]
    fn bench_dense_region_playback_cursor() {
        let len = 1_000_000u32;
        let model = dense_model(len);
        let t0 = std::time::Instant::now();
        let mut cursor = PlaybackNoteCursor::default();
        let mut count = 0u32;
        let mut last = 0u32;
        while let Some((note, side)) = peek_merged(&model, 60, &mut cursor, 0, len) {
            assert_eq!(side, MergedSide::Region);
            assert!(note.start_tick >= last);
            last = note.start_tick;
            advance_merged(&model, 60, &mut cursor, side);
            count += 1;
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(count, len);
        println!(
            "[bench_dense_region_playback] region={len} notes consumed={count} elapsed={ms:.3}ms ({:.1}ns/note)",
            ms * 1e6 / f64::from(len)
        );
    }
}
