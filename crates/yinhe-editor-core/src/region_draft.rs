//! 未闭合 MIRINAE 区域草稿及其局部撤销/重做历史。
//!
//! 草稿只服务于逐点绘制过程中尚未提交为永久对象的图形；已提交区域仍走
//! 工程级撤销。每个文档各自保存草稿与历史，切换文档不会丢失正在绘制的形状。
//! 生成参数（力度/网格/力度渐变）与几何一起进入草稿局部历史，修改参数可撤销。

use yinhe_types::{EdgeLink, MirinaeRegion, Region, RegionGrid, RegionId, VelocityGradient};

#[derive(Clone, Debug, PartialEq, Default)]
pub struct RegionDraftSnapshot {
    pub geometry: Region,
    pub links: Vec<EdgeLink>,
    pub velocity: u8,
    pub grid: Option<RegionGrid>,
    pub velocity_gradient: VelocityGradient,
}

/// 正在逐点绘制的区域草稿。
#[derive(Clone, Debug)]
pub struct RegionDraft {
    /// 发起第一笔时固定的文档身份。
    pub doc_id: u64,
    /// 发起第一笔时固定的目标轨道（中途切换书写轨不得改变提交目标）。
    pub track: u16,
    /// 发起第一笔时固定的写入力度。
    pub velocity: u8,
    /// 发起第一笔时的 PPQ；变换后草稿失效，避免用旧几何写进新 PPQ。
    pub ppq: u32,
    geometry: Region,
    links: Vec<EdgeLink>,
    grid: Option<RegionGrid>,
    velocity_gradient: VelocityGradient,
    undo: Vec<RegionDraftSnapshot>,
    redo: Vec<RegionDraftSnapshot>,
}

impl RegionDraft {
    pub fn new(doc_id: u64, track: u16, velocity: u8, ppq: u32) -> Self {
        Self::new_with(doc_id, track, velocity, ppq, None, VelocityGradient::Fixed)
    }

    pub fn new_with(
        doc_id: u64,
        track: u16,
        velocity: u8,
        ppq: u32,
        grid: Option<RegionGrid>,
        velocity_gradient: VelocityGradient,
    ) -> Self {
        Self {
            doc_id,
            track,
            velocity: velocity.clamp(1, 127),
            ppq,
            geometry: Region::default(),
            links: Vec::new(),
            grid,
            velocity_gradient,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    /// 从已有点几何恢复可编辑草稿（例如快速创建失败时恢复，避免卡死）。
    pub fn from_geometry(
        doc_id: u64,
        track: u16,
        velocity: u8,
        ppq: u32,
        geometry: Region,
        links: Vec<EdgeLink>,
    ) -> Self {
        Self::from_geometry_with(
            doc_id,
            track,
            velocity,
            ppq,
            geometry,
            links,
            None,
            VelocityGradient::Fixed,
        )
    }

    /// 带生成参数恢复草稿（失败恢复与默认值初始化共用）。
    #[allow(clippy::too_many_arguments)]
    pub fn from_geometry_with(
        doc_id: u64,
        track: u16,
        velocity: u8,
        ppq: u32,
        geometry: Region,
        links: Vec<EdgeLink>,
        grid: Option<RegionGrid>,
        velocity_gradient: VelocityGradient,
    ) -> Self {
        Self {
            doc_id,
            track,
            velocity: velocity.clamp(1, 127),
            ppq,
            geometry,
            links,
            grid,
            velocity_gradient,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub fn geometry(&self) -> &Region {
        &self.geometry
    }

    pub fn links(&self) -> &[EdgeLink] {
        &self.links
    }

    pub fn grid(&self) -> Option<RegionGrid> {
        self.grid
    }

    pub fn velocity_gradient(&self) -> &VelocityGradient {
        &self.velocity_gradient
    }

    pub fn snapshot(&self) -> RegionDraftSnapshot {
        RegionDraftSnapshot {
            geometry: self.geometry.clone(),
            links: self.links.clone(),
            velocity: self.velocity,
            grid: self.grid,
            velocity_gradient: self.velocity_gradient.clone(),
        }
    }

    /// 用给定几何/links 构造一份仍携带当前生成参数的快照（拖动手势起点用）。
    pub fn snapshot_with(&self, geometry: Region, links: Vec<EdgeLink>) -> RegionDraftSnapshot {
        RegionDraftSnapshot {
            geometry,
            links,
            velocity: self.velocity,
            grid: self.grid,
            velocity_gradient: self.velocity_gradient.clone(),
        }
    }

    fn push_step(&mut self, before: RegionDraftSnapshot) -> bool {
        if before == self.snapshot() {
            return false;
        }
        self.undo.push(before);
        if self.undo.len() > 256 {
            self.undo.remove(0);
        }
        self.redo.clear();
        true
    }

    /// 拖动预览：只替换当前几何，不写入撤销历史；松手时由 commit_change 记录一次。
    pub fn set_preview(&mut self, geometry: Region, links: Vec<EdgeLink>) {
        self.geometry = geometry;
        self.links = links;
    }

    /// 提交一次草稿几何编辑：当前状态作为 before 入撤销栈，新状态成为当前并清空重做分支。
    /// 无变化返回 false 且不污染历史。
    pub fn commit_change(
        &mut self,
        before: RegionDraftSnapshot,
        after_geometry: Region,
        after_links: Vec<EdgeLink>,
    ) -> bool {
        let after = RegionDraftSnapshot {
            geometry: after_geometry,
            links: after_links,
            velocity: self.velocity,
            grid: self.grid,
            velocity_gradient: self.velocity_gradient.clone(),
        };
        if before == after {
            return false;
        }
        self.undo.push(before);
        if self.undo.len() > 256 {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.geometry = after.geometry;
        self.links = after.links;
        true
    }

    /// 以当前状态为 before 提交一次几何编辑（单击加锚点、删除、切换类型等）。
    pub fn apply_change(&mut self, geometry: Region, links: Vec<EdgeLink>) -> bool {
        let before = self.snapshot();
        self.commit_change(before, geometry, links)
    }

    /// 一次生成参数编辑（可只改其中一项）：进入草稿局部撤销，不改工程历史。
    pub fn apply_generation_change(
        &mut self,
        velocity: u8,
        grid: Option<RegionGrid>,
        velocity_gradient: VelocityGradient,
    ) -> bool {
        let before = self.snapshot();
        self.velocity = velocity.clamp(1, 127);
        self.grid = grid;
        self.velocity_gradient = velocity_gradient;
        self.push_step(before)
    }

    /// 解析成临时区域对象（含网格/渐变拟合），用于预览与生成量统计。
    pub fn resolved_region(&self) -> MirinaeRegion {
        let mut region = MirinaeRegion::new(
            RegionId::UNASSIGNED,
            self.track,
            self.closed_geometry()
                .unwrap_or_else(|| self.geometry.clone()),
            self.velocity,
        );
        region.grid = self.grid;
        region.velocity_gradient = self.velocity_gradient.fitted_to_geometry(&region.geometry);
        region
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// 撤销草稿上一步；可回到零锚点空白状态，并保留重做能力。
    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo.pop() else {
            return false;
        };
        let current = self.snapshot();
        self.redo.push(current);
        self.restore(&prev);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        let current = self.snapshot();
        self.undo.push(current);
        self.restore(&next);
        true
    }

    fn restore(&mut self, snapshot: &RegionDraftSnapshot) {
        self.geometry = snapshot.geometry.clone();
        self.links = snapshot.links.clone();
        self.velocity = snapshot.velocity;
        self.grid = snapshot.grid;
        self.velocity_gradient = snapshot.velocity_gradient.clone();
    }

    /// 有效闭合轮廓：至少两个锚点且几何非空。
    pub fn closable(&self) -> bool {
        self.geometry
            .primary_contour()
            .is_some_and(|c| c.anchors.len() >= 2)
            && !self.geometry.is_empty()
    }

    /// 提交失败时恢复未闭合绘制状态，保留全部历史。
    pub fn reopen(&mut self) {
        if let Some(c) = self.geometry.primary_contour_mut() {
            c.closed = false;
        }
    }

    /// 生成闭合后的几何副本（草稿本身保持未闭合，提交成功前不丢状态）。
    pub fn closed_geometry(&self) -> Option<Region> {
        if !self.closable() {
            return None;
        }
        let mut geometry = self.geometry.clone();
        if let Some(c) = geometry.primary_contour_mut() {
            c.closed = true;
        }
        Some(geometry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::{Anchor, Contour, Pt, RegionGridAlign};

    fn pt_region(points: &[Pt]) -> Region {
        Region {
            contours: vec![Contour {
                anchors: points.iter().map(|&(t, k)| Anchor::new(t, k)).collect(),
                closed: false,
            }],
        }
    }

    #[test]
    fn draft_undo_redo_branches_and_returns_to_blank() {
        let mut d = RegionDraft::new(7, 2, 100, 480);
        assert!(!d.can_undo());
        let p1 = pt_region(&[(10.0, 60.0)]);
        assert!(d.apply_change(p1.clone(), Vec::new()));
        let p2 = pt_region(&[(10.0, 60.0), (100.0, 62.0)]);
        assert!(d.apply_change(p2.clone(), Vec::new()));
        let p3 = pt_region(&[(10.0, 60.0), (100.0, 62.0), (200.0, 64.0)]);
        assert!(d.apply_change(p3.clone(), Vec::new()));
        assert_eq!(d.geometry(), &p3);

        // 连续撤销到空白，重做完整恢复。
        assert!(d.undo());
        assert_eq!(d.geometry(), &p2);
        assert!(d.undo());
        assert_eq!(d.geometry(), &p1);
        assert!(d.undo());
        assert_eq!(d.geometry(), &Region::default(), "草稿可撤销到空白");
        assert!(!d.undo());
        assert!(d.can_redo());
        assert!(d.redo());
        assert!(d.redo());
        assert!(d.redo());
        assert_eq!(d.geometry(), &p3);
        assert!(!d.redo());

        // 撤销到 p2 后添加新点：截断原 p3 重做分支。
        assert!(d.undo());
        assert_eq!(d.geometry(), &p2);
        let branch = pt_region(&[(10.0, 60.0), (100.0, 62.0), (150.0, 65.0)]);
        assert!(d.apply_change(branch.clone(), Vec::new()));
        assert!(!d.can_redo(), "新编辑清除旧重做分支");
        assert_eq!(d.geometry(), &branch);
    }

    #[test]
    fn draft_commit_records_single_step_for_drag_preview() {
        let mut d = RegionDraft::new(1, 0, 100, 480);
        let a = pt_region(&[(0.0, 60.0), (100.0, 60.0)]);
        assert!(d.apply_change(a.clone(), Vec::new()));
        let before = d.snapshot();
        let dragged = pt_region(&[(0.0, 60.0), (140.0, 65.0)]);
        d.set_preview(dragged.clone(), Vec::new());
        assert_eq!(d.geometry(), &dragged);
        assert!(
            d.commit_change(before, dragged.clone(), Vec::new()),
            "一次拖动只记一步"
        );
        assert!(d.undo());
        assert_eq!(d.geometry(), &a);
    }

    #[test]
    fn draft_generation_params_share_local_history_and_restore_geometry() {
        let mut d = RegionDraft::new_with(1, 0, 100, 480, None, VelocityGradient::Fixed);
        let a = pt_region(&[(0.0, 60.0), (100.0, 60.0)]);
        assert!(d.apply_change(a.clone(), Vec::new()));
        let grid = RegionGrid::new(60, RegionGridAlign::RowStart, 0.5);
        let grad = VelocityGradient::Row {
            start_velocity: 40,
            end_velocity: 120,
        };
        assert!(d.apply_generation_change(90, Some(grid), grad.clone()));
        assert_eq!(d.velocity, 90);
        assert_eq!(d.grid(), Some(grid));
        assert_eq!(d.velocity_gradient(), &grad);
        assert!(d.undo());
        assert_eq!(d.velocity, 100);
        assert_eq!(d.grid(), None);
        assert_eq!(d.velocity_gradient(), &VelocityGradient::Fixed);
        assert_eq!(d.geometry(), &a, "参数撤销不得丢失几何");
        assert!(d.redo());
        assert_eq!(d.grid(), Some(grid));
        // 无变化提交不增长历史。
        assert!(!d.apply_generation_change(90, Some(grid), grad));
    }

    #[test]
    fn draft_target_and_closable_checks() {
        let mut d = RegionDraft::new(99, 3, 77, 480);
        assert_eq!((d.doc_id, d.track, d.velocity, d.ppq), (99, 3, 77, 480));
        assert!(d.closed_geometry().is_none(), "单锚点/空草稿不可闭合");
        assert!(!d.closable());
        let one = pt_region(&[(0.0, 60.0)]);
        d.set_preview(one, Vec::new());
        assert!(!d.closable());
        let two = pt_region(&[(0.0, 60.0), (120.0, 62.0)]);
        d.set_preview(two, Vec::new());
        assert!(d.closable());
        let closed = d.closed_geometry().unwrap();
        assert!(closed.primary_contour().unwrap().closed);
        assert!(
            !d.geometry().primary_contour().unwrap().closed,
            "草稿保持未闭合直到提交成功"
        );
    }
}
