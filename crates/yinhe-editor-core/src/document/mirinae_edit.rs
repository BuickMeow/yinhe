//! 永久 MIRINAE 区域对象的文档级编辑入口。
//!
//! 每个方法先校验目标再修改模型，并返回对应的工程撤销动作；调用方沿用
//! `with_undo` 的事务流程即可获得一次手势一次撤销。

use std::sync::Arc;

use yinhe_core::TrackKind;
use yinhe_types::{EdgeLink, MirinaeRegion, Region, RegionId};

use crate::history::{RegionDelta, UndoAction};

use super::Document;

impl Document {
    fn region_track_allowed(&self, track: u16) -> bool {
        self.data
            .model
            .tracks
            .get(track as usize)
            .is_some_and(|t| t.kind == TrackKind::Midi)
    }

    pub fn region(&self, id: RegionId) -> Option<&MirinaeRegion> {
        self.data.model.region(id)
    }

    /// 在指定 MIDI 轨道上新建永久区域。返回 `(新区域 id, 撤销动作)`。
    pub fn create_region(
        &mut self,
        track: u16,
        geometry: Region,
        links: Vec<EdgeLink>,
        velocity: u8,
    ) -> Option<(RegionId, UndoAction)> {
        if geometry.is_empty() || !self.region_track_allowed(track) {
            return None;
        }
        let model = Arc::make_mut(&mut self.data.model);
        let id = model.alloc_region_id()?;
        let mut region = MirinaeRegion::new(id, track, geometry, velocity);
        region.links = links;
        model.regions.insert(id, region.clone());
        model.bump_region_revision();
        self.data.bump_revision();
        Some((
            id,
            UndoAction::Regions(RegionDelta {
                before: Vec::new(),
                after: vec![region],
            }),
        ))
    }

    /// 用完整的新对象替换已有区域（几何、轨道、力度、联动等共用）。
    /// 内容无变化或目标无效时返回 None。
    pub fn replace_region(&mut self, updated: MirinaeRegion) -> Option<UndoAction> {
        if updated.id == RegionId::UNASSIGNED || !self.region_track_allowed(updated.track) {
            return None;
        }
        let before = self.data.model.region(updated.id)?.clone();
        let mut updated = updated;
        updated.velocity = updated.velocity.clamp(1, 127);
        if before == updated {
            return None;
        }
        let model = Arc::make_mut(&mut self.data.model);
        model.regions.insert(updated.id, updated.clone());
        model.bump_region_revision();
        self.data.bump_revision();
        Some(UndoAction::Regions(RegionDelta {
            before: vec![before],
            after: vec![updated],
        }))
    }

    /// 更新区域几何与联动关系，其余属性保持不变。
    pub fn update_region_geometry(
        &mut self,
        id: RegionId,
        geometry: Region,
        links: Vec<EdgeLink>,
    ) -> Option<UndoAction> {
        let mut updated = self.data.model.region(id)?.clone();
        updated.geometry = geometry;
        updated.links = links;
        self.replace_region(updated)
    }

    /// 切文档/取消手势：丢弃尚未提交的逐点草稿与联动工作副本。
    /// 已提交的永久区域模型不受影响，激活对象会在下次绘制时从模型同步。
    pub fn cancel_region_gesture(&mut self) {
        if self.edit.region_id.is_none() {
            self.edit.region = None;
        }
        self.edit.region_links.clear();
    }

    /// 删除指定区域。
    pub fn remove_region(&mut self, id: RegionId) -> Option<UndoAction> {
        let model = Arc::make_mut(&mut self.data.model);
        let before = model.regions.remove(&id)?;
        model.bump_region_revision();
        self.data.bump_revision();
        Some(UndoAction::Regions(RegionDelta {
            before: vec![before],
            after: Vec::new(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::UndoStack;
    use crate::project_data::ProjectData;
    use yinhe_core::{TrackData, YinModel};

    fn doc_with_tracks() -> Document {
        let model = YinModel {
            tracks: vec![
                Arc::new(TrackData::new(0, 0)),
                Arc::new({
                    let mut t = TrackData::new(0, 1);
                    t.kind = TrackKind::Audio;
                    t
                }),
            ],
            ..Default::default()
        };
        Document {
            data: ProjectData::new(Arc::new(model), Default::default(), Default::default()),
            edit: Default::default(),
            history: UndoStack::new(),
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
    fn track_changes_remap_delete_and_undo_regions() {
        let mut doc = Document::empty();
        let geometry = Region::swept_line((0.0, 60.0), (480.0, 64.0), 120.0);
        let (id, action) = doc
            .create_region(2, geometry.clone(), Vec::new(), 100)
            .expect("创建区域");
        doc.push_undo(action, "region-create", doc.capture_snapshot());

        // 删除前面的轨：区域跟随重映射，不串到别的轨。
        let before = doc.capture_snapshot();
        let remove_idx1 = doc.remove_track(1).expect("删除轨道");
        doc.push_undo(remove_idx1, "track-remove", before);
        assert_eq!(doc.region(id).unwrap().track, 1);

        // 撤销删除：轨道与区域轨道归属一起恢复。
        assert!(doc.undo());
        assert_eq!(doc.region(id).unwrap().track, 2);

        // 删除区域所在轨道：区域一并移除；撤销恢复原 RegionId 与轨道。
        let before = doc.capture_snapshot();
        let remove_region_track = doc.remove_track(2).expect("删除区域轨道");
        doc.push_undo(remove_region_track, "track-remove-region", before);
        assert!(doc.region(id).is_none());
        assert!(doc.undo());
        let restored = doc.region(id).expect("撤销应恢复被删轨上的区域");
        assert_eq!(restored.track, 2);
        assert_eq!(restored.geometry, geometry);
    }

    #[test]
    fn create_update_remove_region_produce_deltas_and_keep_ids() {
        let mut doc = doc_with_tracks();
        let geometry = Region::swept_line((0.0, 60.0), (480.0, 64.0), 120.0);
        let (id, action) = doc
            .create_region(0, geometry.clone(), Vec::new(), 100)
            .expect("MIDI 轨应可创建区域");
        assert_eq!(id, RegionId(1));
        assert!(matches!(action, UndoAction::Regions(_)));
        assert_eq!(doc.data.model.regions.len(), 1);
        assert_eq!(doc.data.model.note_count, 0, "区域不物化普通音符");

        // 无效轨道/空几何拒绝。
        assert!(
            doc.create_region(1, geometry.clone(), Vec::new(), 100)
                .is_none()
        );
        assert!(
            doc.create_region(0, Region::default(), Vec::new(), 100)
                .is_none()
        );

        let moved = {
            let mut g = geometry.clone();
            g.translate(240.0, 0.0);
            g
        };
        let update = doc
            .update_region_geometry(id, moved.clone(), Vec::new())
            .expect("几何变化应产生 undo");
        assert!(matches!(update, UndoAction::Regions(_)));
        assert_eq!(doc.region(id).unwrap().geometry, moved);
        assert!(
            doc.update_region_geometry(id, moved.clone(), Vec::new())
                .is_none()
        );

        let remove = doc.remove_region(id).expect("删除应产生 undo");
        assert!(matches!(remove, UndoAction::Regions(_)));
        assert!(doc.region(id).is_none());
        assert!(doc.remove_region(id).is_none());
    }
}
