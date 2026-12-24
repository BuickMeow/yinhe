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
        self.view_bucket(key)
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
        self.view_bucket(key)
            .range_including_long(tick_start, tick_end)
    }

    fn display_key_count(&self) -> u16 {
        // 黑乐谱扩展音域：项目里只要有任何 key ≥ 128 的音符，AR lane
        // 就用 256 键纵向范围，否则这些音符会画到 lane 外面（压到上一条轨）。
        // O(128) 的空桶检查，每帧调用一次，不需要维护缓存。
        if (yinhe_types::KEY_COUNT / 2..yinhe_types::KEY_COUNT)
            .any(|key| !self.view_bucket(key as u8).is_empty())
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

    fn key_summary(&self, key: u8, block_ticks: u32) -> Option<Arc<KeySummary>> {
        if self.has_region_view(key) {
            // 区域合并视图不写入 LOD 缓存；让 AR 回退原始桶遍历，避免缓存陈旧。
            return None;
        }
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
}
