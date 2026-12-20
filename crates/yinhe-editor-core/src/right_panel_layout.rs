//! 右栏多栏选项卡布局模型（可拖拽停靠）。
//!
//! 右栏由若干**栏（[`PanelColumn`]）**垂直堆叠，栏之间用可拖拽分割线分隔，
//! 最少 1 栏、最多不限。每栏是一个**选项卡组**：多个 [`PanelKind`] 横向排布，
//! 一次显示其中选中的那个。
//!
//! 用户拖动选项卡可实现：并入其它栏、在栏之间分裂出新栏、上下重排。
//! 该结构跨会话持久化（见 `LayoutSettings`）。

use serde::{Deserialize, Serialize};

/// 右栏可停靠的面板类型（选项卡）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PanelKind {
    /// 音轨属性。
    Track,
    /// 通道属性（MIX：音量/声像/输出/乐器/发送）。
    Channel,
    /// 已迁移为独立弹窗（保留枚举值用于旧配置清理）。
    Batch,
    /// 图层（每轨选中/可见/锁定）。
    Layers,
    /// 全局音色库（所有未单独配置通道的默认音色库，与应用设置同步）。
    Soundfont,
    /// 已移除（保留枚举值用于旧配置清理）。
    ProjectTree,
    /// 事件浏览器表格。
    EventBrowser,
    /// 历史记录。
    History,
    /// 音轨统计（音符/事件/音色数量）。
    Summary,
    /// 歌曲统计（工程名称/作者/PPQ/事件统计等）。
    Song,
    /// 选框统计（选框位置/数量/跨度等只读信息）。
    Selection,
}

impl PanelKind {
    /// 全部面板类型（用于旧布局迁移补齐）。
    pub const ALL: [PanelKind; 9] = [
        PanelKind::Track,
        PanelKind::Channel,
        PanelKind::EventBrowser,
        PanelKind::Layers,
        PanelKind::Soundfont,
        PanelKind::History,
        PanelKind::Summary,
        PanelKind::Song,
        PanelKind::Selection,
    ];

    /// 选项卡标题 i18n key。
    pub fn label_key(self) -> &'static str {
        match self {
            PanelKind::Track => "panel.section.track",
            PanelKind::Channel => "panel.section.channel",
            PanelKind::Batch => "panel.tab.batch",
            PanelKind::Layers => "panel.section.layers",
            PanelKind::Soundfont => "panel.section.soundfont",
            PanelKind::ProjectTree => "panel.section.tree",
            PanelKind::EventBrowser => "panel.section.events",
            PanelKind::History => "panel.tab.history",
            PanelKind::Summary => "panel.tab.summary",
            PanelKind::Song => "panel.tab.song",
            PanelKind::Selection => "panel.tab.selection",
        }
    }
}

/// 一个栏内的选项卡组。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PanelColumn {
    /// 栏内选项卡（横向排列）。
    pub tabs: Vec<PanelKind>,
    /// 当前选中显示的选项卡下标。
    pub active: usize,
    /// 相对高度权重（同一右栏内按权重分配高度）。
    pub height_weight: f32,
}

impl PanelColumn {
    /// 新建只含一个选项卡的栏。
    pub fn single(kind: PanelKind) -> Self {
        Self {
            tabs: vec![kind],
            active: 0,
            height_weight: 1.0,
        }
    }

    /// 当前选中的选项卡（越界回落首个）。
    pub fn active_kind(&self) -> Option<PanelKind> {
        self.tabs
            .get(self.active)
            .copied()
            .or_else(|| self.tabs.first().copied())
    }
}

/// 右栏多栏布局。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RightPanelLayout {
    pub columns: Vec<PanelColumn>,
}

/// 左右侧栏共用组件池的布局版本：0/缺省表示旧版左右独立布局（可能重复）。
pub const SIDE_POOL_SCHEMA_VERSION: u8 = 1;

impl Default for RightPanelLayout {
    fn default() -> Self {
        // 右栏默认：上[音轨属性,通道属性] / 下[音轨统计,歌曲统计,选框统计]。
        // 图层/事件/历史记录归左栏默认布局（[`default_left_layout`]），
        // 左右共用同一个组件池，每个面板只出现一次。
        Self {
            columns: vec![
                PanelColumn {
                    tabs: vec![PanelKind::Track, PanelKind::Channel],
                    active: 0,
                    height_weight: 1.0,
                },
                PanelColumn {
                    tabs: vec![PanelKind::Summary, PanelKind::Song, PanelKind::Selection],
                    active: 0,
                    height_weight: 1.0,
                },
            ],
        }
    }
}

/// 左栏默认布局：图层+音色库 / 事件浏览器 / 历史记录 三栏纵向堆叠。
pub fn default_left_layout() -> RightPanelLayout {
    RightPanelLayout {
        columns: vec![
            PanelColumn {
                tabs: vec![PanelKind::Layers, PanelKind::Soundfont],
                active: 0,
                height_weight: 1.0,
            },
            PanelColumn::single(PanelKind::EventBrowser),
            PanelColumn::single(PanelKind::History),
        ],
    }
}

/// 给已有共用池布局补齐后来新增的面板（当前为「音色库」），不重置用户
/// 已调整的排列：左右都没有该面板时，并入含「图层」的栏；没有图层栏则
/// 在左栏新建一栏。返回是否有改动。
pub fn ensure_soundfont_panel(left: &mut RightPanelLayout, right: &mut RightPanelLayout) -> bool {
    if left.contains(PanelKind::Soundfont) || right.contains(PanelKind::Soundfont) {
        return false;
    }
    if let Some(col) = left
        .columns
        .iter_mut()
        .find(|c| c.tabs.contains(&PanelKind::Layers))
    {
        col.tabs.push(PanelKind::Soundfont);
        return true;
    }
    if let Some(col) = right
        .columns
        .iter_mut()
        .find(|c| c.tabs.contains(&PanelKind::Layers))
    {
        col.tabs.push(PanelKind::Soundfont);
        return true;
    }
    left.columns.push(PanelColumn::single(PanelKind::Soundfont));
    true
}

/// 把旧版左右独立侧栏布局迁移到共用组件池（v0 → v1）。
///
/// 旧版右栏默认包含全部面板，而左栏默认是「图层 / 事件 / 历史记录」，
/// 两侧会出现重复。迁移后左栏统一为默认三栏，上述三个面板归左栏，
/// 其余面板归右栏；每个面板只出现一次。返回是否有改动。
pub fn migrate_side_pools(left: &mut RightPanelLayout, right: &mut RightPanelLayout) -> bool {
    const LEFT_OWNED: [PanelKind; 4] = [
        PanelKind::Layers,
        PanelKind::Soundfont,
        PanelKind::EventBrowser,
        PanelKind::History,
    ];
    let mut changed = false;
    changed |= right.remove_retired_tabs();
    // 左栏只允许拥有自己的默认面板；旧版自定义的左栏排列合法时保留，
    // 缺面板 / 非法内容（例如已退役面板）时回落默认三栏。
    let left_valid = !left.columns.is_empty()
        && left
            .columns
            .iter()
            .all(|c| !c.tabs.is_empty() && c.tabs.iter().all(|k| LEFT_OWNED.contains(k)));
    if !left_valid {
        *left = default_left_layout();
        changed = true;
    }
    for kind in LEFT_OWNED {
        changed |= left.ensure_kind(kind);
    }
    for kind in LEFT_OWNED {
        if right.contains(kind) {
            right.take_tab(kind);
            changed = true;
        }
    }
    // 右栏只补齐自己应有的面板（旧配置可能缺少后来新增的统计类标签）。
    for kind in [
        PanelKind::Track,
        PanelKind::Channel,
        PanelKind::Summary,
        PanelKind::Song,
        PanelKind::Selection,
    ] {
        changed |= right.ensure_kind(kind);
    }
    changed
}

impl RightPanelLayout {
    /// 是否任意栏包含该选项卡。
    pub fn contains(&self, kind: PanelKind) -> bool {
        self.columns.iter().any(|c| c.tabs.contains(&kind))
    }

    /// 补齐缺失的选项卡（旧持久化布局迁移用）。返回是否有改动。
    ///
    /// 新增选项卡后，老配置里不会自动出现；补齐保证所有 [`PanelKind`] 都可访问。
    pub fn remove_retired_tabs(&mut self) -> bool {
        let mut changed = false;
        for col in &mut self.columns {
            let before = col.tabs.len();
            let active_kind = col.active_kind();
            col.tabs
                .retain(|k| !matches!(k, PanelKind::Batch | PanelKind::ProjectTree));
            if col.tabs.len() != before {
                changed = true;
                if let Some(kind) = active_kind
                    && let Some(pos) = col.tabs.iter().position(|&k| k == kind)
                {
                    col.active = pos;
                } else {
                    col.active = col.active.min(col.tabs.len().saturating_sub(1));
                }
            }
        }
        let before = self.columns.len();
        self.columns.retain(|c| !c.tabs.is_empty());
        if self.columns.len() != before {
            changed = true;
        }
        if self.columns.is_empty() {
            self.columns.push(PanelColumn::single(PanelKind::Track));
            changed = true;
        }
        changed
    }

    /// 补齐单个缺失的选项卡；返回是否新增。
    fn ensure_kind(&mut self, kind: PanelKind) -> bool {
        if self.contains(kind) {
            return false;
        }
        match self.sibling_column(kind) {
            Some(i) => self.move_tab(kind, i, usize::MAX),
            None => {
                let at = match kind {
                    PanelKind::Track | PanelKind::Channel => 0,
                    PanelKind::History
                    | PanelKind::Summary
                    | PanelKind::Song
                    | PanelKind::Selection => self.columns.len(),
                    _ => self.columns.len().min(1),
                };
                self.split_new_column(kind, at);
            }
        }
        true
    }

    /// 补齐缺失的选项卡（旧持久化布局迁移用）。返回是否有改动。
    ///
    /// 新增选项卡后，老配置里不会自动出现；补齐保证所有 [`PanelKind`] 都可访问。
    pub fn ensure_all(&mut self) -> bool {
        let mut changed = self.remove_retired_tabs();
        for kind in PanelKind::ALL {
            changed |= self.ensure_kind(kind);
        }
        changed
    }

    /// 与 `kind` 同属一组、且已存在的栏下标（用于把缺失选项卡补到同类栏）。
    fn sibling_column(&self, kind: PanelKind) -> Option<usize> {
        let siblings: &[PanelKind] = match kind {
            PanelKind::Layers => &[PanelKind::Soundfont, PanelKind::EventBrowser],
            PanelKind::Soundfont => &[PanelKind::Layers],
            PanelKind::EventBrowser => &[PanelKind::Layers],
            PanelKind::History => &[PanelKind::Summary, PanelKind::Song, PanelKind::Selection],
            PanelKind::Summary => &[PanelKind::History, PanelKind::Song, PanelKind::Selection],
            PanelKind::Song => &[PanelKind::History, PanelKind::Summary, PanelKind::Selection],
            PanelKind::Selection => &[PanelKind::History, PanelKind::Summary, PanelKind::Song],
            PanelKind::Track => &[PanelKind::Channel],
            PanelKind::Channel => &[PanelKind::Track],
            PanelKind::Batch | PanelKind::ProjectTree => return None,
        };
        self.columns
            .iter()
            .position(|c| siblings.iter().any(|s| c.tabs.contains(s)))
    }

    /// 把某选项卡从所有栏移除；返回其原所属栏下标。
    ///
    /// 移除后空栏被删除；允许布局暂时为空（跨侧栏拖动把本侧最后一个面板
    /// 带走时，本侧可以没有栏）。
    fn take_tab(&mut self, kind: PanelKind) -> Option<usize> {
        let mut removed_from = None;
        for (i, col) in self.columns.iter_mut().enumerate() {
            if let Some(pos) = col.tabs.iter().position(|&k| k == kind) {
                col.tabs.remove(pos);
                if col.active >= col.tabs.len() {
                    col.active = col.tabs.len().saturating_sub(1);
                }
                removed_from = Some(i);
                break;
            }
        }
        if removed_from.is_some() {
            self.columns.retain(|c| !c.tabs.is_empty());
        }
        removed_from
    }

    /// 把 `kind` 插入指定栏（`column_idx` 越界落到末栏；没有栏时新建一栏）。
    fn insert_tab(&mut self, kind: PanelKind, column_idx: usize, insert_idx: usize) {
        if self.columns.is_empty() {
            self.columns.push(PanelColumn::single(kind));
            return;
        }
        let idx = column_idx.min(self.columns.len() - 1);
        let col = &mut self.columns[idx];
        let pos = insert_idx.min(col.tabs.len());
        col.tabs.insert(pos, kind);
        col.active = pos;
    }

    /// 把 `kind` 移到 `column_idx` 栏的 `insert_idx` 位置（同栏内即重排）。
    ///
    /// `insert_idx` 按**移动前**该栏的选项卡顺序计算（0..=len）；移除源选项卡后
    /// 会自动修正插入点与目标栏下标（源栏可能因搬空而被删除）。
    pub fn move_tab(&mut self, kind: PanelKind, mut column_idx: usize, mut insert_idx: usize) {
        let src = self.columns.iter().position(|c| c.tabs.contains(&kind));
        let src_pos = src.map(|ci| {
            self.columns[ci]
                .tabs
                .iter()
                .position(|&k| k == kind)
                .unwrap_or(0)
        });
        if let (Some(si), Some(sp)) = (src, src_pos) {
            let src_single = self.columns[si].tabs.len() == 1;
            // 同栏：移除后插入点前移。
            if si == column_idx && sp < insert_idx {
                insert_idx = insert_idx.saturating_sub(1);
            }
            // 源栏被搬空删除后，目标栏下标前移。
            if src_single && si < column_idx {
                column_idx = column_idx.saturating_sub(1);
            }
        }
        self.take_tab(kind);
        self.insert_tab(kind, column_idx, insert_idx);
    }

    /// 在 `at` 处分裂出新栏，仅含 `kind`（若已存在于本布局别处先移除）。
    pub fn split_new_column(&mut self, kind: PanelKind, at: usize) {
        let src = self.columns.iter().position(|c| c.tabs.contains(&kind));
        let src_single = src.is_some_and(|i| self.columns[i].tabs.len() == 1);
        self.take_tab(kind);
        let at = if src_single
            && let Some(i) = src
            && i < at
        {
            at - 1
        } else {
            at
        };
        let at = at.min(self.columns.len());
        self.columns.insert(at, PanelColumn::single(kind));
    }

    /// 从另一侧布局取走 `kind`，并入本布局的 `column_idx` 栏 `insert_idx` 位置。
    pub fn move_tab_from(
        &mut self,
        other: &mut RightPanelLayout,
        kind: PanelKind,
        column_idx: usize,
        insert_idx: usize,
    ) {
        other.take_tab(kind);
        self.insert_tab(kind, column_idx, insert_idx);
    }

    /// 从另一侧布局取走 `kind`，并在本布局 `at` 处新建一栏。
    pub fn split_new_column_from(
        &mut self,
        other: &mut RightPanelLayout,
        kind: PanelKind,
        at: usize,
    ) {
        let src = other.columns.iter().position(|c| c.tabs.contains(&kind));
        let src_single = src.is_some_and(|i| other.columns[i].tabs.len() == 1);
        other.take_tab(kind);
        let at = if src_single
            && let Some(i) = src
            && i < at
        {
            at - 1
        } else {
            at
        };
        let at = at.min(self.columns.len());
        self.columns.insert(at, PanelColumn::single(kind));
    }

    /// 重新选中的选项卡（供 Ctrl/菜单快速定位），返回是否在本布局找到并选中。
    pub fn focus_tab(&mut self, kind: PanelKind) -> bool {
        self.set_active(kind)
    }

    fn set_active(&mut self, kind: PanelKind) -> bool {
        for col in self.columns.iter_mut() {
            if let Some(pos) = col.tabs.iter().position(|&k| k == kind) {
                col.active = pos;
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_has_two_columns_with_expected_tabs() {
        let l = RightPanelLayout::default();
        assert_eq!(l.columns.len(), 2);
        assert_eq!(
            l.columns[0].tabs,
            vec![PanelKind::Track, PanelKind::Channel]
        );
        assert_eq!(
            l.columns[1].tabs,
            vec![PanelKind::Summary, PanelKind::Song, PanelKind::Selection]
        );
        let left = default_left_layout();
        for kind in left.columns.iter().flat_map(|c| c.tabs.iter()) {
            assert!(!l.contains(*kind), "左右默认布局不得重复面板 {kind:?}");
        }
    }

    #[test]
    fn move_tab_moves_between_columns() {
        let mut l = RightPanelLayout::default();
        l.move_tab(PanelKind::Summary, 0, usize::MAX);
        assert!(l.columns[0].tabs.contains(&PanelKind::Summary));
        assert_eq!(
            l.columns
                .iter()
                .filter(|c| c.tabs.contains(&PanelKind::Summary))
                .count(),
            1
        );
    }

    #[test]
    fn move_tab_reorders_within_column() {
        let mut l = RightPanelLayout::default();
        l.move_tab(PanelKind::Song, 1, 0);
        assert_eq!(
            l.columns[1].tabs,
            vec![PanelKind::Song, PanelKind::Summary, PanelKind::Selection]
        );
        assert_eq!(l.columns[1].active, 0);
    }

    #[test]
    fn move_tab_moves_single_tab_column_forward() {
        let mut l = RightPanelLayout {
            columns: vec![
                PanelColumn::single(PanelKind::Track),
                PanelColumn {
                    tabs: vec![PanelKind::EventBrowser, PanelKind::Layers],
                    active: 0,
                    height_weight: 1.0,
                },
            ],
        };
        l.move_tab(PanelKind::Track, 1, 2);
        assert_eq!(l.columns.len(), 1);
        assert_eq!(
            l.columns[0].tabs,
            vec![PanelKind::EventBrowser, PanelKind::Layers, PanelKind::Track]
        );
    }

    #[test]
    fn move_tab_within_single_column_does_not_duplicate() {
        let mut l = RightPanelLayout {
            columns: vec![PanelColumn::single(PanelKind::Track)],
        };
        l.move_tab(PanelKind::Track, 0, 0);
        assert_eq!(l.columns.len(), 1);
        assert_eq!(l.columns[0].tabs, vec![PanelKind::Track]);
    }

    #[test]
    fn split_new_column_inserts_at_position() {
        let mut l = RightPanelLayout {
            columns: vec![
                PanelColumn {
                    tabs: vec![PanelKind::Track, PanelKind::Channel],
                    active: 0,
                    height_weight: 1.0,
                },
                PanelColumn {
                    tabs: vec![PanelKind::Summary, PanelKind::Song],
                    active: 0,
                    height_weight: 1.0,
                },
                PanelColumn::single(PanelKind::Selection),
            ],
        };
        l.split_new_column(PanelKind::Song, 1);
        assert_eq!(l.columns.len(), 4);
        assert_eq!(l.columns[1].tabs, vec![PanelKind::Song]);
        assert_eq!(l.columns[2].tabs, vec![PanelKind::Summary]);
    }

    #[test]
    fn split_new_column_with_last_tab_does_not_duplicate() {
        let mut l = RightPanelLayout {
            columns: vec![PanelColumn::single(PanelKind::Track)],
        };
        l.split_new_column(PanelKind::Track, 0);
        assert_eq!(l.columns.len(), 1);
        assert_eq!(l.columns[0].tabs, vec![PanelKind::Track]);
    }

    #[test]
    fn ensure_all_adds_missing_layers() {
        let mut l = RightPanelLayout {
            columns: vec![
                PanelColumn::single(PanelKind::Track),
                PanelColumn {
                    tabs: vec![PanelKind::EventBrowser],
                    active: 0,
                    height_weight: 1.0,
                },
                PanelColumn {
                    tabs: vec![PanelKind::History, PanelKind::Summary],
                    active: 0,
                    height_weight: 1.0,
                },
            ],
        };
        assert!(l.ensure_all());
        assert_eq!(
            l.columns[1].tabs,
            vec![
                PanelKind::EventBrowser,
                PanelKind::Layers,
                PanelKind::Soundfont
            ]
        );
        assert!(!l.ensure_all());
    }

    #[test]
    fn retired_tabs_are_removed_from_old_layout() {
        let mut l = RightPanelLayout {
            columns: vec![
                PanelColumn {
                    tabs: vec![PanelKind::Track, PanelKind::Channel, PanelKind::Batch],
                    active: 2,
                    height_weight: 1.0,
                },
                PanelColumn::single(PanelKind::ProjectTree),
                PanelColumn {
                    tabs: vec![
                        PanelKind::ProjectTree,
                        PanelKind::EventBrowser,
                        PanelKind::Layers,
                    ],
                    active: 1,
                    height_weight: 1.0,
                },
            ],
        };
        assert!(l.remove_retired_tabs());
        assert!(!l.contains(PanelKind::Batch));
        assert!(!l.contains(PanelKind::ProjectTree));
        assert_eq!(l.columns.len(), 2);
        assert_eq!(
            l.columns[0].tabs,
            vec![PanelKind::Track, PanelKind::Channel]
        );
        assert_eq!(l.columns[0].active, 1);
        assert_eq!(
            l.columns[1].tabs,
            vec![PanelKind::EventBrowser, PanelKind::Layers]
        );
        assert_eq!(l.columns[1].active, 0);
        assert!(l.ensure_all());
        assert_eq!(l.columns.len(), 3);
        assert_eq!(
            l.columns[1].tabs,
            vec![
                PanelKind::EventBrowser,
                PanelKind::Layers,
                PanelKind::Soundfont
            ]
        );
        assert!(!l.contains(PanelKind::Batch));
        assert!(!l.contains(PanelKind::ProjectTree));
        assert!(!l.ensure_all());
    }

    #[test]
    fn taking_last_tab_leaves_side_empty() {
        let mut l = RightPanelLayout {
            columns: vec![PanelColumn::single(PanelKind::Track)],
        };
        assert!(l.take_tab(PanelKind::Track).is_some());
        assert!(l.columns.is_empty());
    }

    #[test]
    fn move_tab_from_other_side_keeps_single_owner() {
        let mut left = default_left_layout();
        let mut right = RightPanelLayout::default();
        right.move_tab_from(&mut left, PanelKind::Layers, 0, 0);
        assert!(!left.contains(PanelKind::Layers));
        assert!(right.contains(PanelKind::Layers));
        right.split_new_column_from(&mut left, PanelKind::History, 0);
        assert!(!left.contains(PanelKind::History));
        assert_eq!(right.columns[0].tabs, vec![PanelKind::History]);
        // 左右任意面板只出现一次。
        for kind in PanelKind::ALL {
            let n = usize::from(left.contains(kind)) + usize::from(right.contains(kind));
            assert_eq!(n, 1, "面板 {kind:?} 应恰好出现一次");
        }
    }

    #[test]
    fn ensure_soundfont_panel_adds_to_layers_column_keeping_layout() {
        let mut left = RightPanelLayout {
            columns: vec![
                PanelColumn {
                    tabs: vec![PanelKind::History, PanelKind::Layers],
                    active: 0,
                    height_weight: 2.5,
                },
                PanelColumn::single(PanelKind::EventBrowser),
            ],
        };
        let mut right = RightPanelLayout::default();
        assert!(ensure_soundfont_panel(&mut left, &mut right));
        assert_eq!(
            left.columns[0].tabs,
            vec![PanelKind::History, PanelKind::Layers, PanelKind::Soundfont]
        );
        assert_eq!(left.columns[0].active, 0);
        assert_eq!(left.columns[0].height_weight, 2.5);
        assert!(!ensure_soundfont_panel(&mut left, &mut right));
    }

    #[test]
    fn ensure_soundfont_panel_follows_layers_on_right_or_creates_column() {
        let mut left = RightPanelLayout::default();
        let mut right = RightPanelLayout {
            columns: vec![PanelColumn {
                tabs: vec![PanelKind::Track, PanelKind::Layers],
                active: 0,
                height_weight: 1.0,
            }],
        };
        assert!(ensure_soundfont_panel(&mut left, &mut right));
        assert_eq!(
            right.columns[0].tabs,
            vec![PanelKind::Track, PanelKind::Layers, PanelKind::Soundfont]
        );
        assert!(!left.contains(PanelKind::Soundfont));

        // 两侧都没有图层栏时，在左栏新建一栏。
        let mut left = RightPanelLayout {
            columns: vec![PanelColumn::single(PanelKind::Track)],
        };
        let mut right = RightPanelLayout {
            columns: vec![PanelColumn::single(PanelKind::Channel)],
        };
        assert!(ensure_soundfont_panel(&mut left, &mut right));
        assert_eq!(
            left.columns.last().unwrap().tabs,
            vec![PanelKind::Soundfont]
        );
    }

    #[test]
    fn moving_last_panel_out_leaves_other_side_intact() {
        let mut left = RightPanelLayout {
            columns: vec![PanelColumn::single(PanelKind::Layers)],
        };
        let mut right = RightPanelLayout::default();
        right.split_new_column_from(&mut left, PanelKind::Layers, 0);
        assert!(left.columns.is_empty());
        assert_eq!(right.columns[0].tabs, vec![PanelKind::Layers]);
        assert_eq!(right.columns.len(), 3);
    }

    #[test]
    fn migrate_side_pools_removes_duplicates_and_is_idempotent() {
        let old_right = RightPanelLayout {
            columns: vec![
                PanelColumn {
                    tabs: vec![PanelKind::Track, PanelKind::Channel],
                    active: 0,
                    height_weight: 1.0,
                },
                PanelColumn {
                    tabs: vec![PanelKind::EventBrowser, PanelKind::Layers],
                    active: 0,
                    height_weight: 1.0,
                },
                PanelColumn {
                    tabs: vec![
                        PanelKind::History,
                        PanelKind::Summary,
                        PanelKind::Song,
                        PanelKind::Selection,
                    ],
                    active: 0,
                    height_weight: 1.0,
                },
            ],
        };
        let mut left = default_left_layout();
        let mut right = old_right;
        assert!(migrate_side_pools(&mut left, &mut right));
        assert_eq!(left, default_left_layout());
        assert_eq!(right, RightPanelLayout::default());
        for kind in PanelKind::ALL {
            let n = usize::from(left.contains(kind)) + usize::from(right.contains(kind));
            assert_eq!(n, 1, "面板 {kind:?} 应恰好出现一次");
        }
        assert!(!migrate_side_pools(&mut left, &mut right));
    }

    #[test]
    fn focus_tab_selects_within_column() {
        let mut l = RightPanelLayout::default();
        assert!(l.focus_tab(PanelKind::Selection));
        assert_eq!(l.columns[1].active, 2);
        assert!(!l.focus_tab(PanelKind::Layers));
    }

    #[test]
    fn roundtrip_serde() {
        let l = RightPanelLayout::default();
        let json = serde_json::to_string(&l).unwrap();
        let back: RightPanelLayout = serde_json::from_str(&json).unwrap();
        assert_eq!(l, back);
    }
}
