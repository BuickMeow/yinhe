//! B 工单：按 (port, channel) 合并 MIDI 轨（导入/导出共用的可执行轨道合并规则）。

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{Value, json};
use yinhe_core::{TrackKind, YinModel};

#[derive(Clone, Debug, Default)]
pub struct TrackMergeReport {
    pub tracks_before: usize,
    pub tracks_after: usize,
    pub merged_groups: Vec<Value>,
}

impl TrackMergeReport {
    pub fn to_json(&self) -> Value {
        json!({
            "tracks_before": self.tracks_before,
            "tracks_after": self.tracks_after,
            "merged_track_count": self.tracks_before.saturating_sub(self.tracks_after),
            "merged_groups": self.merged_groups,
            "rule": "同 TrackKind::Midi 且同 port/channel 的轨道合并到首轨；音符/自动化 lane/Program Change/歌词/和弦合并，Clip 按合并后音符范围重建",
        })
    }
}

/// 将所有 MIDI 轨按 (port, channel) 分组，同组非首轨并入首轨。
pub fn merge_tracks_by_port_channel(model: &mut YinModel) -> TrackMergeReport {
    let old_tracks = model.tracks.clone();
    let tracks_before = old_tracks.len();
    let mut target_of: Vec<usize> = (0..old_tracks.len()).collect();
    let mut groups: BTreeMap<(u8, u8), Vec<usize>> = BTreeMap::new();
    for (i, t) in old_tracks.iter().enumerate() {
        if t.kind == TrackKind::Midi {
            groups.entry((t.port, t.channel)).or_default().push(i);
        }
    }
    let mut merged_groups = Vec::new();
    for ((port, channel), indices) in &groups {
        if indices.len() <= 1 {
            continue;
        }
        let first = indices[0];
        for &idx in &indices[1..] {
            target_of[idx] = first;
        }
        merged_groups.push(json!({
            "port": port,
            "channel": channel,
            "kept": {
                "index": first,
                "uuid": old_tracks[first].uuid,
                "name": old_tracks[first].name,
            },
            "merged": indices[1..].iter().map(|&i| json!({
                "index": i,
                "uuid": old_tracks[i].uuid,
                "name": old_tracks[i].name,
            })).collect::<Vec<_>>(),
        }));
    }
    if merged_groups.is_empty() {
        return TrackMergeReport {
            tracks_before,
            tracks_after: tracks_before,
            merged_groups,
        };
    }

    let kept_old: Vec<usize> = (0..old_tracks.len())
        .filter(|&i| target_of[i] == i)
        .collect();
    let mut new_index_of_old = vec![usize::MAX; old_tracks.len()];
    for (new_idx, &old_idx) in kept_old.iter().enumerate() {
        new_index_of_old[old_idx] = new_idx;
    }
    let mut remap: Vec<u16> = vec![u16::MAX; old_tracks.len()];
    for (old_idx, &target_old) in target_of.iter().enumerate() {
        let new_idx = new_index_of_old[target_old];
        remap[old_idx] = u16::try_from(new_idx).unwrap_or(u16::MAX);
    }

    let mut new_tracks: Vec<Arc<yinhe_core::TrackData>> = kept_old
        .iter()
        .map(|&old_idx| Arc::new((*old_tracks[old_idx]).clone()))
        .collect();

    for (old_idx, source) in old_tracks.iter().enumerate() {
        let target_old = target_of[old_idx];
        if target_old == old_idx {
            continue;
        }
        let target_new = new_index_of_old[target_old];
        let target = Arc::make_mut(&mut new_tracks[target_new]);
        for lane in &source.automation_lanes {
            if let Some(existing) = target
                .automation_lanes
                .iter_mut()
                .find(|l| l.target == lane.target)
            {
                existing.events.extend(lane.events.iter().copied());
            } else {
                let mut merged = lane.clone();
                merged.track = target_new as u16;
                target.automation_lanes.push(merged);
            }
        }
        target
            .program_change
            .extend(source.program_change.iter().copied());
        target.lyrics.extend(source.lyrics.iter().cloned());
        target.chord.extend(source.chord.iter().cloned());
    }
    for track in &mut new_tracks {
        let t = Arc::make_mut(track);
        t.program_change.sort_by_key(|e| e.tick);
        t.lyrics.sort_by_key(|e| e.tick);
        t.chord.sort_by_key(|e| e.tick);
        for lane in &mut t.automation_lanes {
            lane.events.sort_by_key(|e| e.tick);
        }
    }

    model.tracks = new_tracks;
    model.apply_track_remap(&remap);
    for track in &mut model.tracks {
        Arc::make_mut(track).clips.clear();
    }
    model.next_clip_id = 1;
    model.sync_automation_lane_tracks();
    model.rebuild();
    model.init_clips_from_notes();
    model.renumber_automation_ids_keep_duplicates();

    TrackMergeReport {
        tracks_before,
        tracks_after: model.tracks.len(),
        merged_groups,
    }
}
