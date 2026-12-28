//! Implement `yinhe_types::NoteSource` for `YinModel`.
//!
//! This trait is the contract between data sources and rendering / audio
//! consumers. By implementing it on YinModel directly, every component
//! that already speaks NoteSource (PianoRoll, Arrangement) works without
//! changes.

use yinhe_types::{Note, NoteBucket, NoteRangeIter, NoteSource, TimeSigEvent};

use crate::model::YinModel;

fn push_region_note(out: &mut Vec<Note>, track: u16, note: yinhe_types::RegionNote) {
    out.push(Note {
        id: 0,
        start_tick: note.start_tick,
        end_tick: note.end_tick,
        velocity: note.velocity,
        track,
    });
}

fn sort_region_notes(out: &mut [Note]) {
    out.sort_by_key(|n| (n.start_tick, n.end_tick, n.track, n.id));
}

/// 音符几何内容指纹：只汇总普通音符与区域派生音符的按 key 修订。
///
/// 文档全局 `revision` 还会随轨道名称/颜色、混音参数、保存元数据等变化；
/// 渲染层若直接依赖它会因无关编辑整层失效。这里只编码真正影响音符实例
/// 几何的内容版本，供 PR/AR 缓存与渐进纹理判断失效。
pub fn note_geometry_signature(
    note_revisions: &[u64; yinhe_types::KEY_COUNT],
    region_revisions: Option<&[u64; yinhe_types::KEY_COUNT]>,
) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut mix = |value: u64| {
        hash = (hash ^ value).wrapping_mul(0x0000_0100_0000_01B3);
    };
    for &revision in note_revisions {
        mix(revision);
    }
    match region_revisions {
        Some(revisions) => {
            mix(1);
            for &revision in revisions {
                mix(revision);
            }
        }
        None => mix(0),
    }
    hash
}

impl YinModel {
    /// AR 时间窗口内的音符内容指纹（普通音符 + 区域派生音符）。
    ///
    /// 普通音符按 `NoteBucket` 块修订号汇总：只有与 `[tick_start, tick_end]`
    /// 可能相交的块参与哈希，屏外块编辑不会令当前窗口失效；块粒度保守
    /// 到 65536 音符块。区域对象是少量权威几何，只要存在区域就沿用全局
    /// 区域修订（编辑区域仍会重建，保证正确性）。
    pub fn window_note_signature(&self, tick_start: u32, tick_end: u32) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut mix = |value: u64| {
            hash = (hash ^ value).wrapping_mul(0x0000_0100_0000_01B3);
        };
        for (key, bucket) in self.notes.iter().enumerate() {
            mix(key as u64);
            mix(bucket.window_revision(tick_start, tick_end));
        }
        if self.regions.is_empty()
            && self.region_revision == 0
            && self.region_stats_revision == 0
            && self.region_note_count == 0
        {
            mix(0);
        } else {
            mix(1);
            mix(self.region_revision);
            mix(self.region_stats_revision);
            mix(u64::from(self.region_note_count));
            for &revision in &self.region_revisions {
                mix(revision);
            }
        }
        hash
    }
}

impl NoteSource for YinModel {
    fn key_notes(&self, key: u8) -> &NoteBucket {
        self.notes[key as usize].as_ref()
    }

    fn region_revisions(&self) -> Option<&[u64; yinhe_types::KEY_COUNT]> {
        Some(&self.region_revisions)
    }

    fn collect_region_notes_in_range(
        &self,
        key: u8,
        tick_start: u32,
        tick_end: u32,
        out: &mut Vec<Note>,
    ) {
        if tick_end <= tick_start || !NoteSource::has_region_notes(self, key) {
            return;
        }
        let ppq = self.meta.ppq;
        for region in self.regions.values() {
            if !region.may_touch_key(key) {
                continue;
            }
            for note in region.generated_notes_in_window(ppq, key, key, tick_start, tick_end) {
                push_region_note(out, region.track, note);
            }
        }
        sort_region_notes(out);
    }

    fn collect_region_notes_start_range(&self, key: u8, lo: u32, hi: u32, out: &mut Vec<Note>) {
        if hi <= lo || !NoteSource::has_region_notes(self, key) {
            return;
        }
        let ppq = self.meta.ppq;
        for region in self.regions.values() {
            if !region.may_touch_key(key) {
                continue;
            }
            for note in region.generated_notes_in_window(ppq, key, key, lo, hi) {
                if note.start_tick >= lo && note.start_tick < hi {
                    push_region_note(out, region.track, note);
                }
            }
        }
        sort_region_notes(out);
    }

    fn collect_region_notes(&self, key: u8, out: &mut Vec<Note>) {
        if !NoteSource::has_region_notes(self, key) {
            return;
        }
        let ppq = self.meta.ppq;
        for region in self.regions.values() {
            if !region.may_touch_key(key) {
                continue;
            }
            for note in region.generated_notes_in_range(ppq, key, key) {
                push_region_note(out, region.track, note);
            }
        }
        sort_region_notes(out);
    }

    fn region_note_count(&self, key: u8) -> usize {
        if self.region_revision == self.region_stats_revision
            && !self
                .region_active_keys
                .get(key as usize)
                .copied()
                .unwrap_or(false)
        {
            return 0;
        }
        let ppq = self.meta.ppq;
        self.regions.values().fold(0usize, |acc, region| {
            if !region.may_touch_key(key) {
                return acc;
            }
            acc.saturating_add(region.generated_note_count(ppq, key) as usize)
        })
    }

    fn region_notes_before(&self, key: u8, tick: u32) -> usize {
        if self.region_revision == self.region_stats_revision
            && !self
                .region_active_keys
                .get(key as usize)
                .copied()
                .unwrap_or(false)
        {
            return 0;
        }
        let ppq = self.meta.ppq;
        self.regions.values().fold(0usize, |acc, region| {
            if !region.may_touch_key(key) {
                return acc;
            }
            acc.saturating_add(region.generated_note_count_before(ppq, key, Some(tick)) as usize)
        })
    }

    fn tracks_key_presence(
        &self,
        tracks: &[u16],
        out: &mut [bool; yinhe_types::KEY_COUNT],
    ) -> bool {
        out.fill(false);
        if tracks.is_empty() {
            return true;
        }
        let has_region_track = self
            .regions
            .values()
            .any(|region| tracks.contains(&region.track));
        for key in 0..yinhe_types::KEY_COUNT {
            let stats_hit = self.bucket_track_stats[key]
                .keys()
                .any(|track| tracks.contains(track));
            let region_hit = has_region_track && self.region_active_keys[key];
            out[key] = stats_hit || region_hit;
        }
        true
    }

    fn has_region_notes(&self, key: u8) -> bool {
        YinModel::has_region_notes(self, key)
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
        if (yinhe_types::KEY_COUNT / 2..yinhe_types::KEY_COUNT)
            .any(|key| !self.notes[key].is_empty() || self.has_region_notes(key as u8))
        {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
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

    #[test]
    fn note_geometry_signature_ignores_non_note_metadata_and_tracks_note_changes() {
        let mut model = YinModel {
            tracks: vec![Arc::new(crate::TrackData::new(0, 0))],
            ..Default::default()
        };
        model.load_track_notes(vec![vec![crate::NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 480,
            key: 60,
            velocity: 100,
        }]]);
        model.rebuild();
        let signature = |model: &YinModel| {
            note_geometry_signature(&model.note_revisions, Some(&model.region_revisions))
        };
        let base = signature(&model);

        Arc::make_mut(&mut model.tracks[0]).name = "renamed".into();
        Arc::make_mut(&mut model.tracks[0]).color = [1.0, 0.2, 0.3, 1.0];
        model.meta.name = "song".into();
        assert_eq!(
            signature(&model),
            base,
            "轨道/工程元数据变化不应改变音符几何指纹"
        );

        let target = *model.notes[60].range(0, 1).next().expect("应有音符");
        model
            .update_note_at(60, target.start_tick, target.track, target.id, |n| {
                n.velocity = 90;
            })
            .expect("更新音符");
        let after_note_edit = signature(&model);
        assert_ne!(after_note_edit, base, "音符内容变化必须改变几何指纹");

        model.region_revisions[60] = model.region_revisions[60].wrapping_add(1);
        assert_ne!(
            signature(&model),
            after_note_edit,
            "区域派生音符版本变化必须改变几何指纹"
        );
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
        model.rebuild_region_stats();
        assert_eq!(model.note_count, 3);
        assert!(model.region_note_count > 0);
        assert_eq!(
            model.view_note_count(),
            u64::from(model.note_count) + u64::from(model.region_note_count)
        );

        // 权威桶只含普通音符，区域音符按需生成，不落入普通桶。
        assert!(model.key_notes(60).iter().all(|n| n.id != 0));
        let mut generated = Vec::new();
        model.collect_region_notes(60, &mut generated);
        assert!(!generated.is_empty());
        assert!(generated.iter().all(|n| n.id == 0));

        // 全量合并流：两路按 start_tick 归并，包含手工与区域音符。
        let merged: Vec<Note> = model.key_notes_all(60).collect();
        assert!(
            merged
                .windows(2)
                .all(|w| w[0].start_tick <= w[1].start_tick)
        );
        assert!(merged.iter().any(|n| n.id == 1 && n.velocity == 50));
        assert!(merged.iter().any(|n| n.id == 0 && n.velocity == 90));

        // 范围合并流与按谓词筛选后的全量流一致。
        for key in 60u8..=62 {
            let all: Vec<Note> = model.key_notes_all(key).collect();
            let range: Vec<Note> = model
                .key_notes_all_in_range(key, 200, 500)
                .filter(|n| n.end_tick >= 200 && n.start_tick < 500)
                .collect();
            let want: Vec<Note> = all
                .iter()
                .filter(|n| n.end_tick >= 200 && n.start_tick < 500)
                .copied()
                .collect();
            assert_eq!(range, want, "key {key} 合并范围候选");

            let start_range: Vec<Note> = model.key_notes_all_start_range(key, 200, 500).collect();
            let want_start: Vec<Note> = all
                .iter()
                .filter(|n| n.start_tick >= 200 && n.start_tick < 500)
                .copied()
                .collect();
            assert_eq!(start_range, want_start, "key {key} 精确起点范围");
        }
    }

    #[test]
    fn dense_region_stats_and_window_collection_never_materialize_whole_grid() {
        use yinhe_types::{
            Anchor, Contour, MirinaeRegion, Region, RegionGrid, RegionGridAlign, RegionId,
        };

        let mut model = YinModel::new_empty_with_16_tracks();
        model.meta.ppq = 480;
        model.tracks = vec![Arc::new(crate::TrackData::new(0, 0))];
        let geometry = Region {
            contours: vec![Contour {
                anchors: vec![
                    Anchor::new(0.0, 60.0),
                    Anchor::new(1_000_000.0, 60.0),
                    Anchor::new(1_000_000.0, 60.0),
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
        assert_eq!(model.region_note_count, 1_000_000);
        assert_eq!(model.view_tick_length(), 1_000_000);
        assert_eq!(NoteSource::region_note_count(&model, 60), 1_000_000);
        assert!(model.has_region_notes(60));
        assert!(model.key_notes(60).is_empty(), "区域不写入权威桶");

        let window: Vec<Note> = model.key_notes_all_in_range(60, 500_000, 500_010).collect();
        assert_eq!(window.len(), 10);
        assert_eq!(window[0].start_tick, 500_000);
        assert_eq!(window[9].end_tick, 500_010);
        assert!(window.iter().all(|n| n.id == 0 && n.track == 0));

        let start_window: Vec<Note> = model
            .key_notes_all_start_range(60, 500_000, 500_010)
            .collect();
        assert_eq!(start_window, window);

        let mut collected = Vec::new();
        model.collect_region_notes_in_range(60, 999_995, 1_000_000, &mut collected);
        assert_eq!(collected.len(), 5);
        assert_eq!(collected[0].start_tick, 999_995);
        assert_eq!(model.region_notes_before(60, 500_000), 500_000);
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
        model.rebuild_region_stats();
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
        // 全量按需生成与窗口/生成结果逐项一致（含 50% 占空比和力度）。
        let mut full_notes = Vec::new();
        model.collect_region_notes(60, &mut full_notes);
        let starts: Vec<u32> = full_notes.iter().map(|n| n.start_tick).collect();
        assert_eq!(starts, vec![0, 60, 120, 180]);
    }

    #[test]
    fn tracks_key_presence_uses_bucket_track_stats() {
        let mut model = YinModel {
            tracks: vec![
                Arc::new(crate::TrackData::new(0, 0)),
                Arc::new(crate::TrackData::new(1, 0)),
                Arc::new(crate::TrackData::new(2, 0)),
            ],
            ..Default::default()
        };
        model.load_track_notes(vec![
            vec![crate::NoteEvent {
                id: 0,
                start_tick: 0,
                end_tick: 120,
                key: 60,
                velocity: 100,
            }],
            vec![],
            vec![crate::NoteEvent {
                id: 0,
                start_tick: 0,
                end_tick: 120,
                key: 61,
                velocity: 100,
            }],
        ]);
        model.rebuild();
        let mut out = [true; yinhe_types::KEY_COUNT];
        assert!(NoteSource::tracks_key_presence(&model, &[2], &mut out));
        assert!(out[61]);
        assert!(!out[60]);
        assert!(NoteSource::tracks_key_presence(&model, &[0, 2], &mut out));
        assert!(out[60] && out[61]);
        assert!(!out[62]);
    }

    #[test]
    fn window_note_signature_ignores_out_of_window_note_edits_and_restores_on_snapshot() {
        let mut model = YinModel {
            tracks: vec![
                Arc::new(crate::TrackData::new(0, 0)),
                Arc::new(crate::TrackData::new(1, 0)),
            ],
            ..Default::default()
        };
        let n = |id, start, key| crate::NoteEvent {
            id,
            start_tick: start,
            end_tick: start + 60,
            key,
            velocity: 100,
        };
        model.load_track_notes(vec![
            vec![n(1, 100, 60), n(2, 100, 62)],
            vec![n(3, 50_000, 61)],
        ]);
        let in_window_before = model.window_note_signature(0, 1_000);
        let global_before =
            note_geometry_signature(&model.note_revisions, Some(&model.region_revisions));

        // 编辑窗口外（时间远大于窗口）的音符：窗口指纹不变，全局指纹变化。
        let outside = model.notes[61].first().copied().expect("outside note");
        let (_, after_outside) = model
            .update_note_at(61, outside.start_tick, outside.track, outside.id, |note| {
                note.velocity = 42;
            })
            .expect("update outside");
        assert_eq!(after_outside.velocity, 42);
        assert_eq!(
            model.window_note_signature(0, 1_000),
            in_window_before,
            "窗口外音符编辑不应令 AR 当前窗口失效"
        );
        assert_ne!(
            note_geometry_signature(&model.note_revisions, Some(&model.region_revisions)),
            global_before,
            "说明这是窗口级而非全局指纹"
        );

        // 窗口内编辑必须改变窗口指纹；恢复到快照后指纹也应恢复。
        let snapshot = model.clone();
        let inside = model.notes[60].first().copied().expect("inside note");
        model
            .update_note_at(60, inside.start_tick, inside.track, inside.id, |note| {
                note.end_tick += 30;
            })
            .expect("update inside");
        let edited = model.window_note_signature(0, 1_000);
        assert_ne!(edited, in_window_before, "窗口内编辑必须使窗口指纹变化");
        assert_eq!(snapshot.window_note_signature(0, 1_000), in_window_before);
    }
}
