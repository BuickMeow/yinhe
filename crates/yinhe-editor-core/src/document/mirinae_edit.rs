//! 永久 MIRINAE 区域对象的文档级编辑入口。
//!
//! 每个方法先校验目标再修改模型，并返回对应的工程撤销动作；调用方沿用
//! `with_undo` 的事务流程即可获得一次手势一次撤销。

use std::sync::Arc;

use yinhe_core::TrackKind;
use yinhe_types::{EdgeLink, MirinaeRegion, Region, RegionGrid, RegionId, VelocityGradient};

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

    /// 切文档/取消瞬态手势：保留每文档未闭合草稿，只清理激活对象工作副本。
    /// 激活对象会在下次绘制时从模型同步；草稿本身保存在 `edit.region_draft`。
    pub fn cancel_region_gesture(&mut self) {
        if self.edit.region_draft.is_some() {
            self.edit.sync_region_draft_working_copy();
            return;
        }
        self.edit.region = None;
        self.edit.region_links.clear();
    }

    /// 开始逐点草稿：固定文档、目标轨道、力度与当前 PPQ。
    pub fn begin_region_draft(&mut self, doc_id: u64, track: u16, velocity: u8) -> bool {
        if !self.region_track_allowed(track) || !self.region_target_editable(track) {
            return false;
        }
        let ppq = self.data.model.meta.ppq;
        self.edit.region_draft = Some(crate::region_draft::RegionDraft::new(
            doc_id, track, velocity, ppq,
        ));
        self.edit.region_id = None;
        self.edit.region_links.clear();
        self.edit.sync_region_draft_working_copy();
        true
    }

    fn region_target_editable(&self, track: u16) -> bool {
        let i = track as usize;
        self.edit
            .track_pianoroll_visible
            .get(i)
            .copied()
            .unwrap_or(true)
            && !self.edit.track_locked.get(i).copied().unwrap_or(false)
    }

    /// 取消未闭合草稿（Esc/切换取消），完整清理几何与历史。
    pub fn cancel_region_draft(&mut self) {
        self.edit.region_draft = None;
        self.edit.region = None;
        self.edit.region_links.clear();
    }

    /// 草稿提交成功后清空草稿（由 RegionCreate 成功路径调用）。
    pub fn finish_region_draft(&mut self) {
        self.edit.region_draft = None;
    }

    /// 撤销草稿上一步；返回是否发生草稿撤销。
    pub fn undo_region_draft(&mut self) -> bool {
        let Some(draft) = self.edit.region_draft.as_mut() else {
            return false;
        };
        if !draft.undo() {
            return false;
        }
        self.edit.sync_region_draft_working_copy();
        self.data.bump_revision();
        true
    }

    /// 重做草稿下一步。
    pub fn redo_region_draft(&mut self) -> bool {
        let Some(draft) = self.edit.region_draft.as_mut() else {
            return false;
        };
        if !draft.redo() {
            return false;
        }
        self.edit.sync_region_draft_working_copy();
        self.data.bump_revision();
        true
    }

    /// 从已有点几何恢复可编辑草稿（快速创建失败时的恢复出口）。
    pub fn start_region_draft_from_geometry(
        &mut self,
        doc_id: u64,
        track: u16,
        velocity: u8,
        geometry: Region,
        links: Vec<EdgeLink>,
    ) -> bool {
        if geometry.is_empty() || !self.region_track_allowed(track) {
            return false;
        }
        let ppq = self.data.model.meta.ppq;
        self.edit.region_draft = Some(crate::region_draft::RegionDraft::from_geometry(
            doc_id, track, velocity, ppq, geometry, links,
        ));
        self.edit.region_id = None;
        self.edit.sync_region_draft_working_copy();
        true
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

/// 批量应用到选中区域的力度渐变预设。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionVelocityPreset {
    /// 取消渐变，恢复固定力度（保留 region.velocity）。
    Fixed,
    /// 水平线性 32 → 127，按每个区域自身外接范围。
    Linear,
    /// 行内相对 32 → 127（每行扫描区间左→右）。
    Row,
}

impl Document {
    /// 批量设置选中区域的非破坏性网格参数（None = 关闭网格）。
    pub fn set_selected_regions_grid(&mut self, grid: Option<RegionGrid>) -> Option<UndoAction> {
        let ids = self.edit.selected.region_members().clone();
        if ids.is_empty() {
            return None;
        }
        let before = self.validate_region_targets(&ids)?;
        let grid = grid.map(|g| RegionGrid::new(g.step_ticks, g.align, g.gate));
        let mut changed_before = Vec::new();
        let mut after = Vec::new();
        for region in before {
            let mut updated = region.clone();
            updated.grid = grid;
            if updated != region {
                changed_before.push(region);
                after.push(updated);
            }
        }
        if after.is_empty() {
            return None;
        }
        Some(self.apply_region_objects_delta(changed_before, after))
    }

    /// 批量设置选中区域的力度渐变预设。
    pub fn apply_selected_regions_velocity_preset(
        &mut self,
        preset: RegionVelocityPreset,
    ) -> Option<UndoAction> {
        let ids = self.edit.selected.region_members().clone();
        if ids.is_empty() {
            return None;
        }
        let before = self.validate_region_targets(&ids)?;
        let mut changed_before = Vec::new();
        let mut after = Vec::new();
        for region in before {
            let mut updated = region.clone();
            updated.velocity_gradient = match preset {
                RegionVelocityPreset::Fixed => VelocityGradient::Fixed,
                RegionVelocityPreset::Linear => {
                    let Some((min_t, max_t, min_k, max_k)) = updated.geometry.rough_bounds() else {
                        continue;
                    };
                    let mid_key = (min_k + max_k) * 0.5;
                    VelocityGradient::Linear {
                        start_velocity: 32,
                        end_velocity: 127,
                        start_tick: min_t,
                        start_key: mid_key,
                        end_tick: max_t,
                        end_key: mid_key,
                    }
                }
                RegionVelocityPreset::Row => VelocityGradient::Row {
                    start_velocity: 32,
                    end_velocity: 127,
                },
            };
            if updated != region {
                changed_before.push(region);
                after.push(updated);
            }
        }
        if after.is_empty() {
            return None;
        }
        Some(self.apply_region_objects_delta(changed_before, after))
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

    #[test]
    fn region_draft_history_is_local_and_survives_document_switch_reset() {
        let mut doc = doc_with_tracks();
        doc.edit.track_pianoroll_visible = vec![true, true];
        doc.edit.track_locked = vec![false, false];
        assert!(doc.begin_region_draft(42, 0, 99));
        let mut geometry = Region {
            contours: vec![yinhe_contract_contour(&[(10.0, 60.0)])],
        };
        let draft = doc.edit.region_draft.as_mut().unwrap();
        assert!(draft.apply_change(geometry.clone(), Vec::new()));
        geometry.contours[0]
            .anchors
            .push(yinhe_contract_anchor(100.0, 62.0));
        assert!(draft.apply_change(geometry.clone(), Vec::new()));
        doc.edit.sync_region_draft_working_copy();
        assert_eq!(
            doc.edit.region_editor_state(),
            crate::edit_state::RegionEditorState::Drawing
        );

        // 工程历史为空时，草稿撤销/重做不触碰工程历史。
        assert_eq!(doc.undo_past_len(), 0);
        assert!(doc.undo(), "Document::undo 在草稿存在时撤销草稿");
        assert_eq!(
            doc.edit.region.as_ref().unwrap().contours[0].anchors.len(),
            1
        );
        assert!(doc.undo());
        assert_eq!(
            doc.edit
                .region
                .as_ref()
                .unwrap()
                .contours
                .first()
                .map_or(0, |c| c.anchors.len()),
            0
        );
        assert!(doc.redo());
        assert!(doc.redo());
        assert_eq!(
            doc.edit.region.as_ref().unwrap().contours[0].anchors.len(),
            2
        );

        // 切文档瞬态清理保留草稿，切回后仍可继续绘制。
        doc.cancel_region_gesture();
        assert!(doc.edit.region_draft.is_some());
        assert_eq!(
            doc.edit.region.as_ref().unwrap().contours[0].anchors.len(),
            2
        );
        assert!(doc.edit.region_draft.as_ref().unwrap().can_undo());
    }

    fn yinhe_contract_anchor(tick: f64, key: f64) -> yinhe_types::Anchor {
        yinhe_types::Anchor::new(tick, key)
    }

    fn yinhe_contract_contour(points: &[(f64, f64)]) -> yinhe_types::Contour {
        yinhe_types::Contour {
            anchors: points
                .iter()
                .map(|&(t, k)| yinhe_types::Anchor::new(t, k))
                .collect(),
            closed: false,
        }
    }

    #[test]
    fn batch_grid_and_velocity_presets_regenerate_views_in_one_undo() {
        use yinhe_types::{Region, RegionGrid, RegionGridAlign, VelocityGradient};
        let mut doc = doc_with_tracks();
        doc.edit.track_locked = vec![false, false];
        let (rid, _) = doc
            .create_region(
                0,
                Region::swept_line((0.0, 60.0), (120.0, 62.0), 120.0),
                Vec::new(),
                90,
            )
            .unwrap();
        let full_rows =
            doc.data
                .model
                .region_notes_in_window(0, 1000, 0, yinhe_types::MAX_KEY, &[true, true]);
        let row_count = full_rows.len();
        assert!(row_count >= 2);
        doc.edit.selected.set_region_members([rid]);
        let before = doc.capture_snapshot();
        let action = doc
            .set_selected_regions_grid(Some(RegionGrid::new(60, RegionGridAlign::RowStart, 0.5)))
            .expect("设置网格");
        doc.push_undo(action, "grid", before);
        let region = doc.region(rid).unwrap();
        assert_eq!(region.grid.unwrap().step_ticks, 60);
        let generated = region.generated_notes(doc.data.model.meta.ppq);
        assert_eq!(generated.len(), row_count * 2, "每行 2 格");
        assert!(generated.iter().all(|n| n.end_tick - n.start_tick == 30));

        let action = doc
            .apply_selected_regions_velocity_preset(RegionVelocityPreset::Row)
            .expect("设置行内渐变");
        doc.push_undo(action, "row", doc.capture_snapshot());
        assert!(matches!(
            doc.region(rid).unwrap().velocity_gradient,
            VelocityGradient::Row { .. }
        ));
        let notes = doc.region(rid).unwrap().generated_notes(480);
        let velocities: Vec<u8> = notes.iter().map(|n| n.velocity).collect();
        assert!(velocities.windows(2).any(|w| w[0] < w[1]));

        // 清除网格与渐变：一次撤销恢复。
        let action = doc.set_selected_regions_grid(None).expect("清除网格");
        doc.push_undo(action, "grid-off", doc.capture_snapshot());
        assert!(doc.region(rid).unwrap().grid.is_none());
        assert!(doc.undo());
        assert!(doc.region(rid).unwrap().grid.is_some());
    }
}
