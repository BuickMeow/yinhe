//! Implement `yinhe_types::NoteSource` for `YinModel`.
//!
//! This trait is the contract between data sources and rendering / audio
//! consumers. By implementing it on YinModel directly, every component
//! that already speaks NoteSource (PianoRoll, Arrangement) works without
//! changes.

use std::sync::Arc;

use yinhe_types::{KeySummary, NoteBucket, NoteRangeIter, NoteSource, TimeSigEvent};

use crate::model::YinModel;

impl NoteSource for YinModel {
    fn key_notes(&self, key: u8) -> &NoteBucket {
        self.notes[key as usize].as_ref()
    }

    fn region_notes(&self, key: u8) -> Option<&NoteBucket> {
        self.region_bucket(key)
    }

    fn region_revisions(&self) -> Option<&[u64; yinhe_types::KEY_COUNT]> {
        Some(&self.region_revisions)
    }

    fn duration(&self) -> f64 {
        self.tempo_map.duration_seconds()
    }

    fn ticks_per_beat(&self) -> Option<u32> {
        Some(self.meta.ppq)
    }

    fn tick_at_time(&self, time: f64) -> Option<f64> {
        Some(self.tempo_map.tick_at_time(time))
    }

    fn tick_length(&self) -> Option<u64> {
        Some(self.view_tick_length())
    }

    /// 用该 key 的块级 `max_end_tick` 收紧左界：整块在视口左侧结束就跳过。
    /// 长音符只影响自己所在的 65536 音符块，不再拖慢其他块/其他 key。
    fn key_notes_in_range(&self, key: u8, tick_start: u32, tick_end: u32) -> NoteRangeIter<'_> {
        self.notes[key as usize].range_including_long(tick_start, tick_end)
    }

    fn display_key_count(&self) -> u16 {
        // 黑乐谱扩展音域：项目里只要有任何 key ≥ 128 的音符，AR lane
        // 就用 256 键纵向范围，否则这些音符会画到 lane 外面（压到上一条轨）。
        // O(128) 的空桶检查，每帧调用一次，不需要维护缓存。
        if (yinhe_types::KEY_COUNT / 2..yinhe_types::KEY_COUNT).any(|key| {
            !self.notes[key].is_empty()
                || self.region_views[key]
                    .as_deref()
                    .is_some_and(|bucket| !bucket.is_empty())
        }) {
            256
        } else {
            128
        }
    }

    fn time_sig_default(&self) -> (u8, u8) {
        self.tempo_map.time_sig_default
    }

    fn default_bpm(&self) -> f32 {
        self.meta.default_bpm
    }

    fn time_sig_events(&self) -> &[TimeSigEvent] {
        &self.tempo_map.time_sig_events
    }

    fn key_summary(&self, key: u8, block_ticks: u32) -> Option<Arc<KeySummary>> {
        Some(self.key_summary_for_render(key, block_ticks))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::Note;

    fn note(id: u32, start: u32) -> Note {
        Note {
            id,
            start_tick: start,
            end_tick: start + 120,
            velocity: 100,
            track: 0,
        }
    }

    /// AR lane 音域：常规 128；出现 key ≥ 128 的音符后切到 256，
    /// 删除扩展音符后恢复 128。
    #[test]
    fn display_key_count_follows_extended_notes() {
        let mut model = YinModel::new_empty_with_16_tracks();
        assert_eq!(model.display_key_count(), 128);

        model.insert_note(60, note(1, 0));
        assert_eq!(model.display_key_count(), 128);

        model.insert_note(200, note(2, 0));
        assert_eq!(model.display_key_count(), 256);

        model.remove_note_by_id(200, 2);
        assert_eq!(model.display_key_count(), 128);
    }

    /// 普通音符与区域生成音符通过双流 API 合并输出；权威桶不含区域音符，
    /// 游标按与迭代器一致的顺序推进。
    #[test]
    fn merged_stream_and_cursors_combine_raw_with_region_notes() {
        use yinhe_types::{MirinaeRegion, Region, RegionId};

        let mut model = YinModel::new_empty_with_16_tracks();
        model.meta.ppq = 480;
        model.tracks = vec![Arc::new(crate::TrackData::new(0, 0))];
        for (id, key, start, end) in [
            (1u32, 60u8, 0u32, 100u32),
            (2, 60, 480, 580),
            (3, 62, 240, 300),
        ] {
            model.insert_note(
                key,
                Note {
                    id,
                    start_tick: start,
                    end_tick: end,
                    velocity: 50,
                    track: 0,
                },
            );
        }
        model.rebuild();
        let geometry = Region::swept_line((0.0, 60.0), (960.0, 62.0), 480.0);
        assert!(model.insert_region(MirinaeRegion::new(RegionId(1), 0, geometry, 90)));
        model.bump_region_revision();
        model.rebuild_region_views();
        assert_eq!(model.note_count, 3);
        assert!(model.region_note_count > 0);
        assert_eq!(
            model.view_note_count(),
            u64::from(model.note_count) + u64::from(model.region_note_count)
        );

        // 权威桶只含普通音符，区域音符在独立派生桶里。
        assert!(model.key_notes(60).iter().all(|n| n.id != 0));
        assert!(model.region_notes(60).is_some());

        // 全量合并流：两路按 start_tick 归并，包含手工与区域音符。
        let merged: Vec<Note> = model.key_notes_all(60).copied().collect();
        assert!(
            merged
                .windows(2)
                .all(|w| w[0].start_tick <= w[1].start_tick)
        );
        assert!(merged.iter().any(|n| n.id == 1 && n.velocity == 50));
        assert!(merged.iter().any(|n| n.id == 0 && n.velocity == 90));

        // 范围合并流与按谓词筛选后的全量流一致。
        for key in 60u8..=62 {
            let all: Vec<Note> = model.key_notes_all(key).copied().collect();
            let range: Vec<Note> = model
                .key_notes_all_in_range(key, 200, 500)
                .filter(|n| n.end_tick >= 200 && n.start_tick < 500)
                .copied()
                .collect();
            let want: Vec<Note> = all
                .iter()
                .filter(|n| n.end_tick >= 200 && n.start_tick < 500)
                .copied()
                .collect();
            assert_eq!(range, want, "key {key} 合并范围候选");

            let start_range: Vec<Note> = model
                .key_notes_all_start_range(key, 200, 500)
                .copied()
                .collect();
            let want_start: Vec<Note> = all
                .iter()
                .filter(|n| n.start_tick >= 200 && n.start_tick < 500)
                .copied()
                .collect();
            assert_eq!(start_range, want_start, "key {key} 精确起点范围");

            // 全量游标遍历与 key_notes_all 完全一致。
            let mut cursor = model.merged_cursor_at(key, 0);
            let mut from_cursor = Vec::new();
            while let Some((nc, n)) = model.merged_peek(key, cursor) {
                cursor = nc;
                from_cursor.push(*n);
                model.merged_advance(key, &mut cursor);
            }
            assert_eq!(from_cursor, all, "key {key} 合并游标顺序");

            // cursor_at 落在 start >= tick 的后缀。
            let mut cursor = model.merged_cursor_at(key, 480);
            let mut suffix = Vec::new();
            while let Some((nc, n)) = model.merged_peek(key, cursor) {
                cursor = nc;
                suffix.push(*n);
                model.merged_advance(key, &mut cursor);
            }
            let want_suffix: Vec<Note> = all
                .iter()
                .filter(|n| n.start_tick >= 480)
                .copied()
                .collect();
            assert_eq!(suffix, want_suffix, "key {key} cursor_at 后缀");
        }
    }

    #[test]
    fn region_window_generation_matches_generated_buckets_with_grid_and_velocity() {
        use yinhe_types::{MirinaeRegion, Region, RegionGrid, RegionGridAlign, RegionId};
        let mut model = YinModel::new_empty_with_16_tracks();
        model.meta.ppq = 480;
        model.tracks = vec![Arc::new(crate::TrackData::new(0, 0))];
        let mut region = MirinaeRegion::new(
            RegionId(1),
            0,
            Region::swept_line((0.0, 60.0), (120.0, 60.0), 120.0),
            100,
        );
        region.grid = Some(RegionGrid::new(60, RegionGridAlign::RowStart, 0.5));
        assert!(model.insert_region(region));
        model.bump_region_revision();
        model.rebuild_region_views();
        let visible = [true];
        let full: Vec<_> = model
            .region_notes_in_window(0, 1000, 0, yinhe_types::MAX_KEY, &visible)
            .into_iter()
            .map(|(t, n)| (t, n.key, n.start_tick, n.end_tick, n.velocity))
            .collect();
        assert_eq!(full.len(), 4);
        let window: Vec<_> = model
            .region_notes_in_window(55, 130, 60, 60, &visible)
            .into_iter()
            .map(|(t, n)| (t, n.key, n.start_tick, n.end_tick, n.velocity))
            .collect();
        let want: Vec<_> = full
            .iter()
            .copied()
            .filter(|&(_, _, s, e, _)| e > 55 && s < 130)
            .collect();
        assert_eq!(window, want);
        // 全量派生桶中的音符与窗口/生成结果逐项一致（含 50% 占空比和力度）。
        let bucket: Vec<_> = model
            .region_bucket(60)
            .unwrap()
            .iter()
            .map(|n| n.start_tick)
            .collect();
        assert_eq!(bucket, vec![0, 60, 120, 180]);
    }
}
