//! 永久 MIRINAE 区域对象的文档级编辑入口。
//!
//! 每个方法先校验目标再修改模型，并返回对应的工程撤销动作；调用方沿用
//! `with_undo` 的事务流程即可获得一次手势一次撤销。

use std::sync::Arc;

use yinhe_core::TrackKind;
use yinhe_types::{
    EdgeLink, MirinaeRegion, Region, RegionGrid, RegionGridAlign, RegionId, VelocityGradient,
};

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
        self.create_region_with_properties(
            track,
            geometry,
            links,
            velocity,
            None,
            yinhe_types::VelocityGradient::Fixed,
        )
    }

    /// 带网格与力度渐变创建永久区域（HUD 默认值/草稿闭合共用）。
    ///
    /// 新建时把 Linear 渐变按几何外接范围拟合为水平线性，并夹紧力度/网格参数。
    #[allow(clippy::too_many_arguments)]
    pub fn create_region_with_properties(
        &mut self,
        track: u16,
        geometry: Region,
        links: Vec<EdgeLink>,
        velocity: u8,
        grid: Option<RegionGrid>,
        velocity_gradient: yinhe_types::VelocityGradient,
    ) -> Option<(RegionId, UndoAction)> {
        if geometry.is_empty() || !self.region_track_allowed(track) {
            return None;
        }
        let model = Arc::make_mut(&mut self.data.model);
        let id = model.alloc_region_id()?;
        let mut region = MirinaeRegion::new(id, track, geometry, velocity);
        region.links = links;
        region.grid = grid.map(|g| RegionGrid::new(g.step_ticks, g.align, g.gate));
        region.velocity_gradient = velocity_gradient.fitted_to_geometry(&region.geometry);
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
        let defaults = &self.edit.region_create_defaults;
        self.edit.region_draft = Some(crate::region_draft::RegionDraft::new_with(
            doc_id,
            track,
            velocity,
            ppq,
            defaults.grid,
            defaults.velocity_gradient.clone(),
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

    /// 修改草稿生成参数：进入草稿局部撤销，不写工程历史、不置脏。
    pub fn update_region_draft_generation(
        &mut self,
        velocity: u8,
        grid: Option<RegionGrid>,
        velocity_gradient: VelocityGradient,
    ) -> bool {
        let Some(draft) = self.edit.region_draft.as_mut() else {
            return false;
        };
        if !draft.apply_generation_change(velocity, grid, velocity_gradient) {
            return false;
        }
        self.edit.sync_region_draft_working_copy();
        self.data.bump_revision();
        self.edit.pianoroll_view.base.dirty = true;
        true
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
        let defaults = &self.edit.region_create_defaults;
        self.edit.region_draft = Some(crate::region_draft::RegionDraft::from_geometry_with(
            doc_id,
            track,
            velocity,
            ppq,
            geometry,
            links,
            defaults.grid,
            defaults.velocity_gradient.clone(),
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

/// 区域参数编辑操作：HUD/菜单共用的字段级规则（只动用户修改的字段）。
#[derive(Clone, Debug, PartialEq)]
pub enum RegionEditOp {
    /// 固定力度（不覆盖网格与渐变）。
    Velocity(u8),
    /// 显式开启/关闭网格：开启只给无网格区域补默认网格，关闭只清网格。
    GridEnabled {
        enabled: bool,
        default_grid: RegionGrid,
    },
    GridStep(u32),
    GridAlign(RegionGridAlign),
    GridDuty(f32),
    GradientPreset(RegionVelocityPreset),
    /// 只写渐变起始力度，保留各对象自己的结束力度与其他字段。
    GradientStart(u8),
    /// 只写渐变结束力度，保留各对象自己的起始力度与其他字段。
    GradientEnd(u8),
    GradientEndpoints(u8, u8),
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
    /// 只对指定永久区域施加一次字段变换；全部目标先校验，无变化返回 None。
    pub fn apply_region_edit(&mut self, ids: &[RegionId], op: RegionEditOp) -> Option<UndoAction> {
        let ids: std::collections::BTreeSet<RegionId> = ids.iter().copied().collect();
        if ids.is_empty() {
            return None;
        }
        let before = self.validate_region_targets(&ids)?;
        let mut changed_before = Vec::new();
        let mut after = Vec::new();
        for region in before {
            let mut updated = region.clone();
            match &op {
                RegionEditOp::Velocity(velocity) => {
                    updated.velocity = (*velocity).clamp(1, 127);
                }
                RegionEditOp::GridEnabled {
                    enabled,
                    default_grid,
                } => {
                    if *enabled {
                        if updated.grid.is_none() {
                            updated.grid = Some(RegionGrid::new(
                                default_grid.step_ticks,
                                default_grid.align,
                                default_grid.gate,
                            ));
                        }
                    } else {
                        updated.grid = None;
                    }
                }
                RegionEditOp::GridStep(step) => {
                    if let Some(grid) = updated.grid.as_mut() {
                        grid.step_ticks = (*step).max(1);
                    }
                }
                RegionEditOp::GridAlign(align) => {
                    if let Some(grid) = updated.grid.as_mut() {
                        grid.align = *align;
                    }
                }
                RegionEditOp::GridDuty(gate) => {
                    if let Some(grid) = updated.grid.as_mut() {
                        grid.gate = if gate.is_finite() {
                            (*gate).clamp(0.05, 1.0)
                        } else {
                            1.0
                        };
                    }
                }
                RegionEditOp::GradientPreset(preset) => {
                    updated.velocity_gradient = match preset {
                        RegionVelocityPreset::Fixed => VelocityGradient::Fixed,
                        RegionVelocityPreset::Linear => VelocityGradient::Linear {
                            start_velocity: 32,
                            end_velocity: 127,
                            start_tick: 0.0,
                            start_key: 0.0,
                            end_tick: 0.0,
                            end_key: 0.0,
                        }
                        .fitted_to_geometry(&updated.geometry),
                        RegionVelocityPreset::Row => VelocityGradient::Row {
                            start_velocity: 32,
                            end_velocity: 127,
                        },
                    };
                }
                RegionEditOp::GradientStart(start) => {
                    let start = (*start).clamp(1, 127);
                    match &mut updated.velocity_gradient {
                        VelocityGradient::Fixed => {}
                        VelocityGradient::Linear {
                            start_velocity: s, ..
                        }
                        | VelocityGradient::Row {
                            start_velocity: s, ..
                        } => *s = start,
                    }
                }
                RegionEditOp::GradientEnd(end) => {
                    let end = (*end).clamp(1, 127);
                    match &mut updated.velocity_gradient {
                        VelocityGradient::Fixed => {}
                        VelocityGradient::Linear {
                            end_velocity: e, ..
                        }
                        | VelocityGradient::Row {
                            end_velocity: e, ..
                        } => *e = end,
                    }
                }
                RegionEditOp::GradientEndpoints(start, end) => {
                    let start = (*start).clamp(1, 127);
                    let end = (*end).clamp(1, 127);
                    match &mut updated.velocity_gradient {
                        VelocityGradient::Fixed => {}
                        VelocityGradient::Linear {
                            start_velocity: s,
                            end_velocity: e,
                            ..
                        }
                        | VelocityGradient::Row {
                            start_velocity: s,
                            end_velocity: e,
                        } => {
                            *s = start;
                            *e = end;
                        }
                    }
                }
            }
            updated.velocity = updated.velocity.clamp(1, 127);
            if updated.grid.is_some() {
                updated.grid = updated
                    .grid
                    .map(|g| RegionGrid::new(g.step_ticks, g.align, g.gate));
            }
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

    fn selected_region_ids(&self) -> Vec<RegionId> {
        self.edit
            .selected
            .region_members()
            .iter()
            .copied()
            .collect()
    }

    /// 只改选中区域的固定力度（不覆盖渐变/网格）。
    pub fn set_selected_regions_velocity(&mut self, velocity: u8) -> Option<UndoAction> {
        let ids = self.selected_region_ids();
        self.apply_region_edit(&ids, RegionEditOp::Velocity(velocity))
    }

    /// 显式开启/关闭网格：开启只给原本无网格的区域补上默认网格，保留已有网格参数；
    /// 关闭只清掉有网格的区域。
    pub fn set_selected_regions_grid_enabled(
        &mut self,
        enabled: bool,
        default_grid: RegionGrid,
    ) -> Option<UndoAction> {
        let ids = self.selected_region_ids();
        self.apply_region_edit(
            &ids,
            RegionEditOp::GridEnabled {
                enabled,
                default_grid,
            },
        )
    }

    /// 只改网格步长（保留各区域自己的对齐与占空比；无网格区域保持不变）。
    pub fn set_selected_regions_grid_step(&mut self, step_ticks: u32) -> Option<UndoAction> {
        let ids = self.selected_region_ids();
        self.apply_region_edit(&ids, RegionEditOp::GridStep(step_ticks))
    }

    /// 只改网格对齐方式（无网格区域保持不变）。
    pub fn set_selected_regions_grid_align(
        &mut self,
        align: RegionGridAlign,
    ) -> Option<UndoAction> {
        let ids = self.selected_region_ids();
        self.apply_region_edit(&ids, RegionEditOp::GridAlign(align))
    }

    /// 只改占空比（0.05..=1.0；无网格区域保持不变）。
    pub fn set_selected_regions_grid_gate(&mut self, gate: f32) -> Option<UndoAction> {
        let ids = self.selected_region_ids();
        self.apply_region_edit(&ids, RegionEditOp::GridDuty(gate))
    }

    /// 只改线性/行内渐变的起止力度端点（固定力度区域保持不变；坐标不动）。
    pub fn set_selected_regions_gradient_endpoints(
        &mut self,
        start_velocity: u8,
        end_velocity: u8,
    ) -> Option<UndoAction> {
        let ids = self.selected_region_ids();
        self.apply_region_edit(
            &ids,
            RegionEditOp::GradientEndpoints(start_velocity, end_velocity),
        )
    }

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

    #[test]
    fn targeted_region_edits_only_touch_changed_fields_and_preserve_heterogeneous_peers() {
        use yinhe_types::{Region, RegionGrid, RegionGridAlign, VelocityGradient};
        let mut doc = doc_with_tracks();
        doc.edit.track_locked = vec![false, false];
        let geom = Region::swept_line((0.0, 60.0), (240.0, 62.0), 120.0);
        let (a, _) = doc
            .create_region_with_properties(
                0,
                geom.clone(),
                Vec::new(),
                50,
                Some(RegionGrid::new(30, RegionGridAlign::Grid, 0.5)),
                VelocityGradient::Row {
                    start_velocity: 10,
                    end_velocity: 20,
                },
            )
            .unwrap();
        let (b, _) = doc
            .create_region_with_properties(
                0,
                geom,
                Vec::new(),
                90,
                Some(RegionGrid::new(60, RegionGridAlign::RowStart, 1.0)),
                VelocityGradient::Row {
                    start_velocity: 30,
                    end_velocity: 40,
                },
            )
            .unwrap();
        doc.edit.selected.set_region_members([a, b]);

        let action = doc.set_selected_regions_grid_step(45).expect("step");
        doc.push_undo(action, "step", doc.capture_snapshot());
        let ra = doc.region(a).unwrap();
        let rb = doc.region(b).unwrap();
        assert_eq!(ra.grid.unwrap().step_ticks, 45);
        assert_eq!(rb.grid.unwrap().step_ticks, 45);
        assert_eq!(ra.grid.unwrap().align, RegionGridAlign::Grid);
        assert_eq!(rb.grid.unwrap().align, RegionGridAlign::RowStart);
        assert_eq!(ra.grid.unwrap().gate, 0.5);
        assert_eq!(rb.grid.unwrap().gate, 1.0);
        assert_eq!(ra.velocity, 50);
        assert_eq!(rb.velocity, 90);
        assert_eq!(
            ra.velocity_gradient,
            VelocityGradient::Row {
                start_velocity: 10,
                end_velocity: 20
            }
        );
        assert!(doc.undo());
        assert_eq!(doc.region(a).unwrap().grid.unwrap().step_ticks, 30);

        let action = doc
            .set_selected_regions_gradient_endpoints(33, 99)
            .expect("endpoints");
        doc.push_undo(action, "endpoints", doc.capture_snapshot());
        for id in [a, b] {
            assert_eq!(
                doc.region(id).unwrap().velocity_gradient,
                VelocityGradient::Row {
                    start_velocity: 33,
                    end_velocity: 99
                }
            );
            assert_eq!(
                doc.region(id).unwrap().velocity,
                if id == a { 50 } else { 90 }
            );
        }

        // 固定力度只改 velocity，不覆盖网格/渐变。
        let action = doc.set_selected_regions_velocity(77).expect("velocity");
        doc.push_undo(action, "velocity", doc.capture_snapshot());
        assert_eq!(doc.region(a).unwrap().velocity, 77);
        assert_eq!(doc.region(b).unwrap().velocity, 77);
        assert!(doc.region(a).unwrap().grid.is_some());
        assert!(matches!(
            doc.region(a).unwrap().velocity_gradient,
            VelocityGradient::Row { .. }
        ));

        // 关闭网格只清 grid，保留力度与渐变。
        let action = doc
            .set_selected_regions_grid_enabled(
                false,
                RegionGrid::new(30, RegionGridAlign::Grid, 1.0),
            )
            .expect("grid off");
        doc.push_undo(action, "off", doc.capture_snapshot());
        assert!(doc.region(a).unwrap().grid.is_none());
        assert!(doc.region(b).unwrap().grid.is_none());
        assert_eq!(doc.region(a).unwrap().velocity, 77);
        assert!(matches!(
            doc.region(a).unwrap().velocity_gradient,
            VelocityGradient::Row { .. }
        ));
        // 无变化不写历史。
        assert!(
            doc.set_selected_regions_grid_enabled(
                false,
                RegionGrid::new(30, RegionGridAlign::Grid, 1.0)
            )
            .is_none()
        );
    }

    #[test]
    fn region_copy_isolates_edits_and_rasterize_only_converts_selected_region() {
        use std::collections::BTreeSet;
        use yinhe_core::NoteEvent;
        use yinhe_types::{RegionGrid, RegionGridAlign, VelocityGradient};

        let mut doc = doc_with_tracks();
        doc.edit.track_pianoroll_visible = vec![true, true];
        doc.edit.track_locked = vec![false, false];
        doc.edit.allow_overlapping_notes = true;
        let add = doc
            .add_note(
                0,
                NoteEvent {
                    id: 0,
                    start_tick: 600,
                    end_tick: 640,
                    key: 70,
                    velocity: 55,
                },
            )
            .expect("add bystander note");
        doc.push_undo(add, "add", doc.capture_snapshot());
        let bystander_id = doc.data.model.notes[70][0].id;
        let bystander_before = doc.data.model.notes[70][0];

        let geometry = Region::swept_line((0.0, 60.0), (240.0, 62.0), 120.0);
        let gradient = VelocityGradient::Linear {
            start_velocity: 20,
            end_velocity: 120,
            start_tick: 0.0,
            start_key: 0.0,
            end_tick: 1.0,
            end_key: 0.0,
        };
        let grid = RegionGrid::new(60, RegionGridAlign::RowStart, 0.5);
        let (a, action) = doc
            .create_region_with_properties(
                0,
                geometry.clone(),
                Vec::new(),
                90,
                Some(grid),
                gradient.clone(),
            )
            .expect("创建区域 A");
        doc.push_undo(action, "create", doc.capture_snapshot());
        let a_before = doc.region(a).unwrap().clone();
        assert_eq!(a_before.velocity, 90);
        assert_eq!(a_before.grid, Some(grid));
        assert!(a_before.generator_is_current());

        // 镜像复制：新 ID、同参数，原件保留。
        doc.edit.selected.clear();
        doc.edit.selected.set_region_members([a]);
        let mirror = doc
            .duplicate_selected_objects_mirrored(crate::FlipAxis::Horizontal)
            .expect("镜像复制区域 A");
        doc.push_undo(mirror, "mirror", doc.capture_snapshot());
        let copy_id = *doc
            .edit
            .selected
            .region_members()
            .iter()
            .next()
            .expect("选区跟随副本");
        assert_ne!(copy_id, a);
        let copy_before = doc.region(copy_id).unwrap().clone();
        assert_eq!(copy_before.velocity, a_before.velocity);
        assert_eq!(copy_before.grid, a_before.grid);
        assert!(
            matches!(
                copy_before.velocity_gradient,
                VelocityGradient::Linear {
                    start_velocity: 120,
                    end_velocity: 20,
                    ..
                }
            ),
            "时间镜像后渐变端点随位置翻转，等价映射保留"
        );
        assert_ne!(copy_before.geometry, a_before.geometry);

        // 改副本参数：只影响副本；原件参数、几何与生成内容不变。
        let edit = doc.set_selected_regions_grid_step(30).expect("改副本步长");
        doc.push_undo(edit, "copy-step", doc.capture_snapshot());
        assert_eq!(doc.region(copy_id).unwrap().grid.unwrap().step_ticks, 30);
        assert_eq!(
            doc.region(copy_id).unwrap().grid.unwrap().align,
            RegionGridAlign::RowStart
        );
        assert_eq!(
            doc.region(copy_id).unwrap().velocity_gradient,
            copy_before.velocity_gradient
        );
        assert_eq!(doc.region(a).unwrap(), &a_before, "原件不得被副本修改影响");

        // 仅显式栅格化选中区域：旁观普通音符不变，未选中的原件 A 仍是区域。
        let copy_edited = doc.region(copy_id).unwrap().clone();
        let copy_notes_before = copy_edited.generated_stats(480).0;
        assert!(copy_notes_before > 0);
        doc.edit.selected.clear();
        doc.edit.selected.set_region_members([copy_id]);
        let raster = doc.rasterize_selected_regions().expect("栅格化副本");
        let before = doc.capture_snapshot();
        doc.push_undo(raster, "rasterize", before);
        assert!(doc.region(copy_id).is_none(), "选中区域身份被转换");
        assert!(doc.region(a).is_some(), "未选中原件 A 保留");
        assert_eq!(doc.region(a).unwrap(), &a_before);
        let bystander = doc.data.model.notes[70]
            .iter()
            .find(|n| n.id == bystander_id)
            .expect("旁观音符仍在");
        assert_eq!(*bystander, bystander_before);
        let generated_count = doc
            .data
            .model
            .notes
            .iter()
            .map(|bucket| bucket.len() as u64)
            .sum::<u64>()
            - doc.data.model.notes[70]
                .iter()
                .filter(|n| n.id == bystander_id)
                .count() as u64;
        assert_eq!(generated_count, copy_notes_before, "普通音符只多出生成结果");

        // 撤销恢复可编辑区域对象（身份/参数/几何）并移除生成音符。
        assert!(doc.undo());
        let restored = doc.region(copy_id).expect("撤销恢复区域对象");
        assert_eq!(restored, &copy_edited);
        assert_eq!(doc.data.model.notes[70].len(), 1);
        assert!(doc.redo());
        assert!(doc.region(copy_id).is_none());
        let _ = (BTreeSet::<yinhe_types::RegionId>::new(), gradient);
    }

    #[test]
    fn create_region_with_properties_fits_linear_gradient_to_geometry() {
        use yinhe_types::{Region, RegionGrid, RegionGridAlign, VelocityGradient};
        let mut doc = doc_with_tracks();
        let geometry = Region::swept_line((10.0, 60.0), (210.0, 70.0), 100.0);
        let (id, _) = doc
            .create_region_with_properties(
                0,
                geometry.clone(),
                Vec::new(),
                80,
                Some(RegionGrid::new(50, RegionGridAlign::RowStart, 0.5)),
                VelocityGradient::Linear {
                    start_velocity: 20,
                    end_velocity: 120,
                    start_tick: 0.0,
                    start_key: 0.0,
                    end_tick: 1.0,
                    end_key: 0.0,
                },
            )
            .unwrap();
        let region = doc.region(id).unwrap();
        let (min_t, max_t, min_k, max_k) = geometry.rough_bounds().unwrap();
        assert_eq!(
            region.velocity_gradient,
            VelocityGradient::Linear {
                start_velocity: 20,
                end_velocity: 120,
                start_tick: min_t,
                start_key: (min_k + max_k) * 0.5,
                end_tick: max_t,
                end_key: (min_k + max_k) * 0.5,
            }
        );
        assert_eq!(region.grid.unwrap().step_ticks, 50);
        let (count, _, _) = region.generated_stats(480);
        assert!(count > 0);
    }
}
