//! MIRINAE 区域栅格化为普通音符。
//!
//! 栅格化是明确的、可撤销的对象转换操作：普通音符保持原 ID 与选区身份，
//! 选中区域按当前生成规则展开为普通音符并分配新 Note ID，区域身份被删除。
//! 原选中音符 + 新生成音符一起进入当前选区（显式成员位图，不按空间反查）。

use std::collections::BTreeSet;
use std::sync::Arc;

use yinhe_core::TrackKind;
use yinhe_types::RegionId;

use crate::batch_ops;
use crate::history::{NoteDelta, RegionDelta, UndoAction};

use super::Document;

impl Document {
    /// 把当前选中的 MIRINAE 区域对象栅格化为普通音符。
    /// 混合选区中已有普通音符完全不动；区域生成失败/目标锁定/ID 耗尽时
    /// 不产生任何部分修改，返回 None。
    pub fn rasterize_selected_regions(&mut self) -> Option<UndoAction> {
        let ids: BTreeSet<RegionId> = self.edit.selected.region_members().clone();
        if ids.is_empty() {
            return None;
        }
        let before_regions = self.validate_region_targets(&ids)?;
        let ppq = self.data.model.meta.ppq;
        for region in &before_regions {
            if !region.generator_is_current() {
                return None;
            }
            if self.data.model.tracks.get(region.track as usize)?.kind != TrackKind::Midi {
                return None;
            }
        }

        // 先收集生成音符的槽位（只读），保持原区域几何不变直到全部校验通过。
        let mut generated: Vec<(yinhe_types::Note, u8)> = Vec::new();
        for region in &before_regions {
            for note in region.generated_notes(ppq) {
                generated.push((
                    yinhe_types::Note {
                        id: 0,
                        start_tick: note.start_tick,
                        end_tick: note.end_tick,
                        velocity: note.velocity.clamp(1, 127),
                        track: region.track,
                    },
                    note.key,
                ));
            }
        }
        if generated.is_empty() {
            return None;
        }

        // 原选区若是矩形态（如全选），先物化已有选中音符，才能与新生成 ID 合并
        // 成精确成员集；之后翻转/移动不会把落点旁观音符吸进来。
        if !self.edit.selected.rects.is_empty() && !self.edit.selected.has_explicit_members() {
            self.edit
                .selected
                .materialize_pending(self.data.model.as_ref());
        }
        let model_before = self.data.model.clone();
        let selected_before = self.edit.selected.clone();

        let count = u32::try_from(generated.len()).ok()?;
        let outcome = (|| -> Option<Vec<(yinhe_types::Note, u8)>> {
            let model = Arc::make_mut(&mut self.data.model);
            let mut next_id = model.alloc_note_id_range(count)?;
            let mut new_by_key: std::collections::HashMap<u8, Vec<yinhe_types::Note>> =
                std::collections::HashMap::new();
            let mut after = Vec::with_capacity(generated.len());
            for (mut note, key) in generated {
                note.id = next_id;
                next_id = next_id.checked_add(1)?;
                new_by_key.entry(key).or_default().push(note);
                after.push((note, key));
            }
            for id in &ids {
                model.regions.remove(id);
            }
            model.sync_next_region_id();
            model.bump_region_revision();
            batch_ops::insert_batch(model, new_by_key);
            Some(after)
        })();

        let Some(after) = outcome else {
            self.data.model = model_before;
            self.edit.selected = selected_before;
            return None;
        };

        let (mut min_tick, mut max_end, mut min_track, mut max_track) =
            (u32::MAX, 0u32, u16::MAX, 0u16);
        for (note, _) in &after {
            min_tick = min_tick.min(note.start_tick);
            max_end = max_end.max(note.end_tick);
            min_track = min_track.min(note.track);
            max_track = max_track.max(note.track);
        }
        let new_ids: Vec<u32> = after.iter().map(|(n, _)| n.id).collect();
        // 追加扫描矩形覆盖新生成音符（可能延伸到原选框外），成员位图精确限定身份。
        self.edit.selected.add_members(new_ids);
        self.edit.selected.add_scan_rect((
            min_tick,
            max_end.saturating_add(1),
            0,
            yinhe_types::MAX_KEY,
            min_track,
            max_track,
        ));
        self.edit.selected.clear_region_selection();

        let note_action = UndoAction::Notes(NoteDelta {
            before: vec![],
            after,
        });
        let region_action = UndoAction::Regions(RegionDelta {
            before: before_regions,
            after: vec![],
        });
        self.data.rebuild_model_dirty();
        self.data.bump_revision();
        Some(UndoAction::Composite(vec![note_action, region_action]))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use yinhe_core::{ConductorData, NoteEvent, TrackData, YinModel};
    use yinhe_types::{MirinaeRegion, Region, RegionId};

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
    fn rasterize_mixed_selection_keeps_existing_note_identity_and_selects_generated_ids() {
        let mut doc = make_doc();
        doc.edit.allow_overlapping_notes = true;
        let action = doc
            .add_note(
                0,
                NoteEvent {
                    id: 0,
                    start_tick: 10,
                    end_tick: 40,
                    key: 50,
                    velocity: 80,
                },
            )
            .unwrap();
        let existing_id = doc.data.model.notes[50].iter().next().unwrap().id;
        doc.push_undo(action, "add", doc.capture_snapshot());
        let (region_id, action) = doc
            .create_region(
                0,
                Region::swept_line((100.0, 60.0), (200.0, 60.0), 60.0),
                Vec::new(),
                99,
            )
            .unwrap();
        doc.push_undo(action, "create", doc.capture_snapshot());
        // 区域派生音符明显延伸到原选框外；选框里还有旁观者。
        doc.add_note(
            0,
            NoteEvent {
                id: 0,
                start_tick: 300,
                end_tick: 320,
                key: 60,
                velocity: 70,
            },
        )
        .unwrap();
        let bystander_id = doc.data.model.notes[60]
            .iter()
            .find(|n| n.start_tick == 300)
            .unwrap()
            .id;

        doc.edit.selected.clear();
        doc.edit.selected.add_rect_track(0, 400, 0, 127, 0, 0);
        doc.edit
            .selected
            .materialize_pending(doc.data.model.as_ref());
        doc.edit.selected.set_members([existing_id]);
        doc.edit.selected.set_region_members([region_id]);

        let action = doc.rasterize_selected_regions().expect("栅格化");
        assert!(matches!(action, UndoAction::Composite(_)));
        assert!(doc.region(region_id).is_none(), "区域身份被删除");
        assert_eq!(doc.data.model.regions.len(), 0);
        let generated: Vec<_> = doc.data.model.notes[60]
            .iter()
            .filter(|n| n.id != bystander_id)
            .collect();
        assert_eq!(generated.len(), 1);
        assert_eq!(generated[0].start_tick, 100);
        assert_eq!(generated[0].velocity, 99);
        assert_ne!(generated[0].id, existing_id);
        assert!(
            doc.edit.selected.members_contains(existing_id),
            "原普通音符身份保留"
        );
        assert!(doc.edit.selected.members_contains(generated[0].id));
        assert!(!doc.edit.selected.members_contains(bystander_id));
        assert!(doc.edit.selected.accepts_note(generated[0], 60));
        assert!(
            !doc.edit.selected.accepts_note(
                doc.data.model.notes[60]
                    .iter()
                    .find(|n| n.id == bystander_id)
                    .unwrap(),
                60
            )
        );
        assert!(doc.edit.selected.region_members().is_empty());

        // 撤销恢复原区域几何/ID 并移除生成音符，原普通音符保持不动。
        let before = doc.capture_snapshot();
        doc.push_undo(action, "rasterize", before);
        assert!(doc.undo());
        assert!(doc.region(region_id).is_some());
        assert_eq!(doc.data.model.notes[60].len(), 1, "只保留原旁观者");
        assert_eq!(doc.data.model.notes[50].len(), 1);
        assert!(doc.redo());
        assert!(doc.region(region_id).is_none());
        assert_eq!(doc.data.model.notes[60].len(), 2);
    }

    #[test]
    fn rasterize_restores_model_when_note_id_range_exhausted() {
        let mut doc = make_doc();
        let (rid, action) = doc
            .create_region(
                0,
                Region::swept_line((0.0, 60.0), (100.0, 60.0), 60.0),
                Vec::new(),
                100,
            )
            .unwrap();
        doc.push_undo(action, "create", doc.capture_snapshot());
        doc.edit.selected.clear();
        doc.edit.selected.set_region_members([rid]);
        Arc::make_mut(&mut doc.data.model).next_note_id = u32::MAX;
        let before = doc.capture_snapshot();
        assert!(doc.rasterize_selected_regions().is_none());
        assert!(doc.region(rid).is_some(), "失败时区域不能被删除");
        assert_eq!(
            doc.data.model.notes.iter().map(|b| b.len()).sum::<usize>(),
            0
        );
        assert_eq!(doc.data.model.next_note_id, u32::MAX);
        let _ = (
            MirinaeRegion::new(RegionId(1), 0, Region::default(), 100),
            before,
        );
    }

    #[test]
    fn rasterize_applies_non_destructive_grid_and_velocity_gradient() {
        use yinhe_types::{RegionGrid, RegionGridAlign, VelocityGradient};
        let mut doc = make_doc();
        let (rid, action) = doc
            .create_region(
                0,
                Region::swept_line((0.0, 60.0), (100.0, 60.0), 100.0),
                Vec::new(),
                90,
            )
            .unwrap();
        doc.push_undo(action, "create", doc.capture_snapshot());
        let mut region = doc.region(rid).unwrap().clone();
        region.grid = Some(RegionGrid::new(50, RegionGridAlign::RowStart, 0.5));
        region.velocity_gradient = VelocityGradient::Row {
            start_velocity: 40,
            end_velocity: 120,
        };
        doc.replace_region(region).unwrap();
        doc.edit.selected.set_region_members([rid]);
        doc.rasterize_selected_regions().expect("栅格化网格区域");
        let notes = &doc.data.model.notes[60];
        assert_eq!(notes.len(), 4);
        assert_eq!(
            notes
                .iter()
                .map(|n| (n.start_tick, n.end_tick, n.velocity))
                .collect::<Vec<_>>(),
            vec![(0, 25, 40), (50, 75, 60), (100, 125, 80), (150, 175, 100)]
        );
    }
}
