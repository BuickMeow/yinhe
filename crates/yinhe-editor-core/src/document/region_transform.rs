//! MIRINAE 区域对象的镜像/翻转变换。
//!
//! 混合选区（普通音符 + 区域）按所有被选对象的实际外接边界建立共享镜像轴，
//! 不按小选框中心变换；普通音符保留原 ID，区域保留原 RegionId。

use std::collections::BTreeSet;
use std::sync::Arc;

use yinhe_types::{MirinaeRegion, RegionId};

use crate::FlipAxis;
use crate::batch_ops;
use crate::history::{NoteDelta, RegionDelta, UndoAction};

use super::Document;

struct ObjectBounds {
    min_tick: f64,
    max_tick: f64,
    min_key: f64,
    max_key: f64,
    min_track: u16,
    max_track: u16,
    empty: bool,
}

impl ObjectBounds {
    fn new() -> Self {
        Self {
            min_tick: f64::INFINITY,
            max_tick: f64::NEG_INFINITY,
            min_key: f64::INFINITY,
            max_key: f64::NEG_INFINITY,
            min_track: u16::MAX,
            max_track: 0,
            empty: true,
        }
    }

    fn include(&mut self, min_t: f64, max_t: f64, min_k: f64, max_k: f64, track: u16) {
        if !min_t.is_finite() || !max_t.is_finite() || !min_k.is_finite() || !max_k.is_finite() {
            return;
        }
        self.min_tick = self.min_tick.min(min_t);
        self.max_tick = self.max_tick.max(max_t);
        self.min_key = self.min_key.min(min_k);
        self.max_key = self.max_key.max(max_k);
        self.min_track = self.min_track.min(track);
        self.max_track = self.max_track.max(track);
        self.empty = false;
    }
}

impl Document {
    /// 翻转选中对象：普通音符、MIRINAE 区域一起翻转（保留 ID）。
    ///
    /// 没有区域成员时沿用既有 [`Document::flip_selected_notes`] 的单类路径；
    /// 有区域成员时按实际被选对象共同边界建立镜像轴，一次性返回 Notes +
    /// Regions 的复合撤销动作。
    pub fn flip_selected_objects(&mut self, axis: FlipAxis) -> Option<UndoAction> {
        if !self.edit.selected.has_region_members() {
            return self.flip_selected_notes(axis);
        }
        let ids: BTreeSet<RegionId> = self.edit.selected.region_members().clone();
        let before_regions = self.validate_region_targets(&ids)?;
        let mut bounds = ObjectBounds::new();
        for region in &before_regions {
            let (min_t, max_t, min_k, max_k) = region.geometry.rough_bounds()?;
            bounds.include(min_t, max_t, min_k, max_k, region.track);
        }
        if bounds.empty {
            return None;
        }

        // 矩形态选区（全选等）先物化已有音符成员，翻转后仍能用显式 ID 命中。
        if !self.edit.selected.rects.is_empty() && !self.edit.selected.has_explicit_members() {
            self.edit
                .selected
                .materialize_pending(self.data.model.as_ref());
        }
        let model = Arc::make_mut(&mut self.data.model);
        let originals = batch_ops::remove_selected(model, &self.edit.selected);
        for (note, key) in &originals {
            bounds.include(
                f64::from(note.start_tick),
                f64::from(note.end_tick),
                f64::from(*key),
                f64::from(*key),
                note.track,
            );
        }
        if bounds.empty {
            return None;
        }
        let axis_tick = bounds.min_tick + bounds.max_tick;
        let axis_key = bounds.min_key + bounds.max_key;

        let mut new_by_key: std::collections::HashMap<u8, Vec<yinhe_types::Note>> =
            std::collections::HashMap::new();
        let mut note_after = Vec::with_capacity(originals.len());
        for (note, old_key) in &originals {
            let mut updated = *note;
            let new_key = match axis {
                FlipAxis::Horizontal => {
                    let gate = note.end_tick.saturating_sub(note.start_tick).max(1);
                    let new_start = (axis_tick - f64::from(note.end_tick)).round().max(0.0) as u32;
                    updated.start_tick = new_start;
                    updated.end_tick = new_start.saturating_add(gate);
                    *old_key
                }
                FlipAxis::Vertical => (axis_key - f64::from(*old_key))
                    .round()
                    .clamp(0.0, f64::from(yinhe_types::MAX_KEY))
                    as u8,
            };
            new_by_key.entry(new_key).or_default().push(updated);
            note_after.push((updated, new_key));
        }
        if !new_by_key.is_empty() {
            batch_ops::insert_batch(model, new_by_key);
        }

        let mut region_after = Vec::with_capacity(before_regions.len());
        for region in &before_regions {
            let mut updated = region.clone();
            match axis {
                FlipAxis::Horizontal => updated.mirror_time_axis(axis_tick),
                FlipAxis::Vertical => updated.mirror_key_axis(axis_key),
            }
            model.regions.insert(updated.id, updated.clone());
            region_after.push(updated);
        }
        model.bump_region_revision();

        if !originals.is_empty() {
            // 翻转前后位置都纳入扫描矩形；成员位图精确限定原选中音符 ID。
            let min_tick = bounds.min_tick.floor().max(0.0) as u32;
            let max_tick = bounds.max_tick.ceil().max(0.0).min(f64::from(u32::MAX)) as u32;
            self.edit.selected.add_scan_rect((
                min_tick,
                max_tick.saturating_add(1),
                0,
                yinhe_types::MAX_KEY,
                bounds.min_track,
                bounds.max_track,
            ));
        }

        model.rebuild_dirty();
        self.data.bump_revision();

        let note_action = if originals.is_empty() {
            None
        } else {
            Some(UndoAction::Notes(NoteDelta {
                before: originals,
                after: note_after,
            }))
        };
        let region_action = if region_after.is_empty() {
            None
        } else {
            Some(UndoAction::Regions(RegionDelta {
                before: before_regions,
                after: region_after,
            }))
        };
        match (note_action, region_action) {
            (Some(a), Some(b)) => Some(UndoAction::Composite(vec![a, b])),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    /// 镜像复制：保留原对象，在同一外接镜像轴内生成水平/垂直翻转副本。
    ///
    /// 普通音符与区域都分配新 ID（区域为独立 RegionId），副本成为当前选区，
    /// 一次撤销同时恢复两类对象。镜像轴使用所有被选对象的实际外接边界。
    pub fn duplicate_selected_objects_mirrored(&mut self, axis: FlipAxis) -> Option<UndoAction> {
        let has_regions = self.edit.selected.has_region_members();
        if !has_regions && self.edit.selected.is_empty() {
            return None;
        }
        let ids: BTreeSet<RegionId> = self.edit.selected.region_members().clone();
        let before_regions = if ids.is_empty() {
            Vec::new()
        } else {
            self.validate_region_targets(&ids)?
        };
        if !self.edit.selected.rects.is_empty() && !self.edit.selected.has_explicit_members() {
            self.edit
                .selected
                .materialize_pending(self.data.model.as_ref());
        }
        let mut bounds = ObjectBounds::new();
        let mut source_notes: Vec<(yinhe_types::Note, u8)> = Vec::new();
        batch_ops::for_each_selected(&self.data.model, &self.edit.selected, |note, key| {
            source_notes.push((*note, key));
            bounds.include(
                f64::from(note.start_tick),
                f64::from(note.end_tick),
                f64::from(key),
                f64::from(key),
                note.track,
            );
        });
        for region in &before_regions {
            let (min_t, max_t, min_k, max_k) = region.geometry.rough_bounds()?;
            bounds.include(min_t, max_t, min_k, max_k, region.track);
        }
        if bounds.empty {
            return None;
        }
        let axis_tick = bounds.min_tick + bounds.max_tick;
        let axis_key = bounds.min_key + bounds.max_key;

        let model_before = self.data.model.clone();
        let selected_before = self.edit.selected.clone();
        type MirrorCopyResult = (Vec<(yinhe_types::Note, u8)>, Vec<MirinaeRegion>);
        let outcome = (|| -> Option<MirrorCopyResult> {
            let model = Arc::make_mut(&mut self.data.model);
            let mut after = Vec::with_capacity(source_notes.len());
            if !source_notes.is_empty() {
                let count = u32::try_from(source_notes.len()).ok()?;
                let mut next_id = model.alloc_note_id_range(count)?;
                let mut new_by_key: std::collections::HashMap<u8, Vec<yinhe_types::Note>> =
                    std::collections::HashMap::new();
                for (note, old_key) in &source_notes {
                    let mut copy = *note;
                    copy.id = next_id;
                    next_id = next_id.checked_add(1)?;
                    let new_key = match axis {
                        FlipAxis::Horizontal => {
                            let gate = note.end_tick.saturating_sub(note.start_tick).max(1);
                            let new_start =
                                (axis_tick - f64::from(note.end_tick)).round().max(0.0) as u32;
                            copy.start_tick = new_start;
                            copy.end_tick = new_start.saturating_add(gate);
                            *old_key
                        }
                        FlipAxis::Vertical => (axis_key - f64::from(*old_key))
                            .round()
                            .clamp(0.0, f64::from(yinhe_types::MAX_KEY))
                            as u8,
                    };
                    new_by_key.entry(new_key).or_default().push(copy);
                    after.push((copy, new_key));
                }
                batch_ops::insert_batch(model, new_by_key);
            }
            let mut region_after = Vec::with_capacity(before_regions.len());
            for region in &before_regions {
                let new_id = model.alloc_region_id()?;
                let mut copy = region.clone();
                copy.id = new_id;
                match axis {
                    FlipAxis::Horizontal => copy.mirror_time_axis(axis_tick),
                    FlipAxis::Vertical => copy.mirror_key_axis(axis_key),
                }
                model.regions.insert(copy.id, copy.clone());
                region_after.push(copy);
            }
            if !region_after.is_empty() {
                model.sync_next_region_id();
                model.bump_region_revision();
            }
            Some((after, region_after))
        })();
        let Some((after, region_after)) = outcome else {
            self.data.model = model_before;
            self.edit.selected = selected_before;
            return None;
        };

        self.edit.selected.clear();
        if !after.is_empty() {
            let mut min_t = u32::MAX;
            let mut max_end = 0u32;
            let mut min_track = u16::MAX;
            let mut max_track = 0u16;
            for (note, _) in &after {
                min_t = min_t.min(note.start_tick);
                max_end = max_end.max(note.end_tick);
                min_track = min_track.min(note.track);
                max_track = max_track.max(note.track);
            }
            self.edit.selected.add_rect_track(
                min_t,
                max_end.saturating_add(1),
                0,
                yinhe_types::MAX_KEY,
                min_track,
                max_track,
            );
            self.edit
                .selected
                .set_members(after.iter().map(|(n, _)| n.id));
        }
        if !region_after.is_empty() {
            self.edit
                .selected
                .set_region_members(region_after.iter().map(|r| r.id));
        }

        let note_action = if after.is_empty() {
            None
        } else {
            Some(UndoAction::Notes(NoteDelta {
                before: vec![],
                after,
            }))
        };
        let region_action = if region_after.is_empty() {
            None
        } else {
            Some(UndoAction::Regions(RegionDelta {
                before: vec![],
                after: region_after,
            }))
        };
        self.data.rebuild_model_dirty();
        self.data.bump_revision();
        match (note_action, region_action) {
            (Some(a), Some(b)) => Some(UndoAction::Composite(vec![a, b])),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use yinhe_core::{ConductorData, NoteEvent, TrackData, YinModel};
    use yinhe_types::{Region, RegionId};

    use crate::FlipAxis;
    use crate::document::Document;
    use crate::history::UndoAction;

    fn make_doc() -> Document {
        let model = YinModel {
            conductor: Arc::new(ConductorData::default()),
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        Document {
            data: crate::project_data::ProjectData::new(
                Arc::new(model),
                Default::default(),
                Default::default(),
            ),
            edit: crate::edit_state::EditState {
                track_visible: vec![true],
                track_pianoroll_visible: vec![true],
                ..Default::default()
            },
            history: crate::history::UndoStack::new(),
            file_name: "test".into(),
            file_path: None,
            mixer: Default::default(),
            mixer_dirty: false,
            mixer_revision: 0,
            doc_id: 0,
            density: Default::default(),
            density_pr: Default::default(),
        }
    }

    #[test]
    fn flip_selected_objects_mirrors_notes_and_regions_on_shared_actual_bounds() {
        let mut doc = make_doc();
        doc.add_note(
            0,
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 200,
                key: 60,
                velocity: 100,
            },
        );
        let note_id = doc.data.model.notes[60][0].id;
        let (rid, _) = doc
            .create_region(
                0,
                Region::swept_line((100.0, 61.0), (200.0, 61.0), 60.0),
                Vec::new(),
                90,
            )
            .unwrap();
        doc.edit.selected.clear();
        doc.edit.selected.add_rect_track(0, 300, 0, 127, 0, 0);
        doc.edit.selected.set_members([note_id]);
        doc.edit.selected.set_region_members([rid]);

        // 实际共同 tick 范围 100..260（区域含 gate 到 260），key 范围 60..61。
        let action = doc
            .flip_selected_objects(FlipAxis::Horizontal)
            .expect("混合水平翻转");
        assert!(matches!(action, UndoAction::Composite(_)));
        let note = doc.data.model.notes[60]
            .iter()
            .find(|n| n.id == note_id)
            .expect("原音符保留 ID");
        assert_eq!((note.start_tick, note.end_tick), (160, 260));
        let region = doc.region(rid).unwrap();
        let (min_t, max_t, _, _) = region.geometry.rough_bounds().unwrap();
        assert_eq!((min_t, max_t), (100.0, 260.0), "区域在实际边界内镜像");
        assert_eq!(region.geometry.start_point().unwrap().0, 260.0);
        assert!(doc.edit.selected.members_contains(note_id));
        assert!(doc.edit.selected.region_members_contains(rid));

        let before = doc.capture_snapshot();
        doc.push_undo(action, "flip", before);

        let action = doc
            .flip_selected_objects(FlipAxis::Vertical)
            .expect("混合垂直翻转");
        assert!(matches!(action, UndoAction::Composite(_)));
        let note_key = doc.data.model.notes[61]
            .iter()
            .find(|n| n.id == note_id)
            .expect("key 60 -> 61");
        assert_eq!(note_key.start_tick, 160);
        let region = doc.region(rid).unwrap();
        assert_eq!(region.geometry.start_point().unwrap().1, 60.0);

        doc.push_undo(action, "flip", doc.capture_snapshot());
        assert!(doc.undo());
        assert!(doc.region(rid).unwrap().geometry.start_point().unwrap().1 == 61.0);
    }

    #[test]
    fn flip_region_only_selection_and_undo_restores_geometry() {
        let mut doc = make_doc();
        let (rid, _) = doc
            .create_region(
                0,
                Region::swept_line((100.0, 60.0), (200.0, 60.0), 60.0),
                Vec::new(),
                90,
            )
            .unwrap();
        doc.edit.selected.clear();
        doc.edit.selected.set_region_members([rid]);
        let action = doc
            .flip_selected_objects(FlipAxis::Horizontal)
            .expect("区域翻转");
        assert!(matches!(action, UndoAction::Regions(_)));
        let before = doc.capture_snapshot();
        assert_eq!(
            doc.region(rid).unwrap().geometry.start_point().unwrap().0,
            260.0
        );
        doc.push_undo(action, "flip", before);
        assert!(doc.undo());
        assert_eq!(
            doc.region(rid).unwrap().geometry.start_point().unwrap().0,
            100.0
        );
        let _ = RegionId(0);
    }

    #[test]
    fn mirror_duplicate_creates_new_ids_and_keeps_originals() {
        let mut doc = make_doc();
        doc.add_note(
            0,
            NoteEvent {
                id: 0,
                start_tick: 100,
                end_tick: 140,
                key: 60,
                velocity: 100,
            },
        );
        let source_note = doc.data.model.notes[60][0].id;
        let (source_region, _) = doc
            .create_region(
                0,
                Region::swept_line((100.0, 62.0), (140.0, 62.0), 60.0),
                Vec::new(),
                88,
            )
            .unwrap();
        doc.edit.selected.clear();
        doc.edit.selected.add_rect_track(100, 200, 60, 64, 0, 0);
        doc.edit.selected.set_members([source_note]);
        doc.edit.selected.set_region_members([source_region]);

        // 实际共同 tick 范围 100..200（区域 gate 到 200），key 60..62。
        let action = doc
            .duplicate_selected_objects_mirrored(FlipAxis::Horizontal)
            .expect("镜像复制");
        assert!(matches!(action, UndoAction::Composite(_)));
        assert_eq!(doc.data.model.notes[60].len(), 2, "原件 + 副本");
        let copy_note = doc.data.model.notes[60]
            .iter()
            .find(|n| n.id != source_note)
            .expect("新 ID 音符副本");
        assert_eq!((copy_note.start_tick, copy_note.end_tick), (160, 200));
        assert_eq!(doc.data.model.regions.len(), 2);
        let copy_region = doc
            .edit
            .selected
            .region_members()
            .iter()
            .next()
            .and_then(|id| doc.region(*id))
            .expect("选区跟随区域副本");
        assert_ne!(copy_region.id, source_region);
        let (min_t, max_t, _, _) = copy_region.geometry.rough_bounds().unwrap();
        assert_eq!((min_t, max_t), (100.0, 200.0), "镜像副本落在同一外接范围");
        assert_eq!(copy_region.geometry.start_point().unwrap().0, 200.0);
        assert!(doc.region(source_region).is_some(), "原区域保留");
        assert!(doc.edit.selected.members_contains(copy_note.id));
        assert!(!doc.edit.selected.members_contains(source_note));
    }
}
