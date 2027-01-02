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
    /// 智能属性：按当前 PR 目标自动跟随（仅 HUD 默认选中，也可在侧栏放置）。
    Smart,
    /// 普通音符属性字段（与侧栏选框统计 / HUD 智能属性共享最终写入）。
    Notes,
    /// MIRINAE 区域属性字段。
    Mirinae,
    /// 类人化任务启动页 / 承载页。
    Humanize,
    /// Riff 精确重复任务启动页 / 承载页。
    RiffTask,
    /// 时间渐变任务启动页 / 承载页。
    WarpTask,
    /// 量化普通音符任务启动页 / 承载页。
    QuantizeTask,
    /// 参数化切分任务启动页 / 承载页。
    SplitTask,
    /// 未知类型（读取新版本或损坏配置时占位，规范化时清除）。
    #[serde(other)]
    Unknown,
}

impl PanelKind {
    /// 全部可放置内容（不含已退役和未知占位）。
    pub const ALL: [PanelKind; 17] = [
        PanelKind::Track,
        PanelKind::Channel,
        PanelKind::EventBrowser,
        PanelKind::Layers,
        PanelKind::Soundfont,
        PanelKind::History,
        PanelKind::Summary,
        PanelKind::Song,
        PanelKind::Selection,
        PanelKind::Smart,
        PanelKind::Notes,
        PanelKind::Mirinae,
        PanelKind::Humanize,
        PanelKind::RiffTask,
        PanelKind::WarpTask,
        PanelKind::QuantizeTask,
        PanelKind::SplitTask,
    ];

    /// 旧版九项侧栏默认面板（默认布局与旧迁移遍历用）。
    pub const LEGACY_SIDEBAR: [PanelKind; 9] = [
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

    /// 面板中文/本地化名称 i18n key（唯一来源）。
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
            PanelKind::Smart => "panel.tab.smart",
            PanelKind::Notes => "panel.tab.notes",
            PanelKind::Mirinae => "panel.tab.mirinae",
            PanelKind::Humanize => "edit_hud.task.humanize",
            PanelKind::RiffTask => "edit_hud.task.riff",
            PanelKind::WarpTask => "edit_hud.task.warp",
            PanelKind::QuantizeTask => "edit_hud.task.quantize",
            PanelKind::SplitTask => "edit_hud.task.split",
            PanelKind::Unknown => "panel.tab.unknown",
        }
    }

    /// 已退役/非法类型：读取后清理，不进入目录。
    pub fn is_retired(self) -> bool {
        matches!(
            self,
            PanelKind::Batch | PanelKind::ProjectTree | PanelKind::Unknown
        )
    }

    /// 是否为可固定并承载编辑任务的页面。
    pub fn is_task(self) -> bool {
        matches!(
            self,
            PanelKind::Humanize
                | PanelKind::RiffTask
                | PanelKind::WarpTask
                | PanelKind::QuantizeTask
                | PanelKind::SplitTask
        )
    }

    /// 是否允许放在左右侧栏。
    pub fn allows_sidebar(self) -> bool {
        !self.is_retired()
    }

    /// 是否允许固定到 HUD。
    pub fn allows_hud(self) -> bool {
        !self.is_retired()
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
    /// 正文是否独立收起；收起保留标签头、活动项与权重。
    #[serde(default)]
    pub collapsed: bool,
}

impl PanelColumn {
    /// 新建只含一个选项卡的栏。
    pub fn single(kind: PanelKind) -> Self {
        Self {
            tabs: vec![kind],
            active: 0,
            height_weight: 1.0,
            collapsed: false,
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
pub const SIDE_POOL_SCHEMA_VERSION: u8 = 2;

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
                    collapsed: false,
                },
                PanelColumn {
                    tabs: vec![PanelKind::Summary, PanelKind::Song, PanelKind::Selection],
                    active: 0,
                    height_weight: 1.0,
                    collapsed: false,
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
                collapsed: false,
            },
            PanelColumn::single(PanelKind::EventBrowser),
            PanelColumn::single(PanelKind::History),
        ],
    }
}

/// HUD 默认单组：智能属性（默认激活）、音符属性、MIRINAE 属性。
/// 首页/变换/添加/整体收起由宿主导航提供，不占持久化标签。
pub fn default_hud_layout() -> RightPanelLayout {
    RightPanelLayout {
        columns: vec![PanelColumn {
            tabs: vec![PanelKind::Smart, PanelKind::Notes, PanelKind::Mirinae],
            active: 0,
            height_weight: 1.0,
            collapsed: false,
        }],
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
    let before_left = left.clone();
    let before_right = right.clone();
    // 1) 各自清理退役/未知/重复/非法权重，保留顺序、活动身份、权重与收起状态。
    left.remove_retired_tabs();
    right.remove_retired_tabs();
    left.sanitize();
    right.sanitize();
    // 2) 左右合计同类唯一：同侧旧配置优先级为保留原位（左侧优先），仅在右侧重复时移除。
    for kind in PanelKind::ALL {
        if left.contains(kind) && right.contains(kind) {
            right.take_tab(kind);
        }
    }
    // 3) 旧版 v0 补齐只在这一轮迁移发生一次：缺失的默认面板补到自己的所属侧。
    const LEFT_OWNED: [PanelKind; 4] = [
        PanelKind::Layers,
        PanelKind::Soundfont,
        PanelKind::EventBrowser,
        PanelKind::History,
    ];
    const RIGHT_OWNED: [PanelKind; 5] = [
        PanelKind::Track,
        PanelKind::Channel,
        PanelKind::Summary,
        PanelKind::Song,
        PanelKind::Selection,
    ];
    for kind in LEFT_OWNED {
        if !left.contains(kind) && !right.contains(kind) {
            left.ensure_kind(kind);
        }
    }
    for kind in RIGHT_OWNED {
        if !left.contains(kind) && !right.contains(kind) {
            right.ensure_kind(kind);
        }
    }
    left.sanitize();
    right.sanitize();
    *left != before_left || *right != before_right
}

/// 旧版共享组件池（v1）升级到 v2：只做非破坏性规范化，不再补齐任何可选面板
/// （用户主动删除的标签不会因加载复活）。返回是否有改动。
pub fn normalize_side_pools(left: &mut RightPanelLayout, right: &mut RightPanelLayout) -> bool {
    let before_left = left.clone();
    let before_right = right.clone();
    left.remove_retired_tabs();
    right.remove_retired_tabs();
    left.sanitize();
    right.sanitize();
    for kind in PanelKind::ALL {
        if left.contains(kind) && right.contains(kind) {
            right.take_tab(kind);
        }
    }
    left.sanitize();
    right.sanitize();
    *left != before_left || *right != before_right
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
        let before = self.clone();
        for col in &mut self.columns {
            let active_kind = col.active_kind();
            col.tabs.retain(|k| !k.is_retired());
            match active_kind {
                Some(kind) if col.tabs.contains(&kind) => {
                    col.active = col.tabs.iter().position(|&k| k == kind).unwrap_or(0);
                }
                _ => col.active = col.active.min(col.tabs.len().saturating_sub(1)),
            }
        }
        self.columns.retain(|c| !c.tabs.is_empty());
        // 空布局是合法的（用户主动删空）：不自动补默认标签。
        *self != before
    }

    /// 规范化：越界活动下标按身份夹紧、去掉空组、重复标签、非法权重并保留其余布局。
    /// 不补齐缺失标签，不把空布局重置为默认。返回是否改动。
    pub fn sanitize(&mut self) -> bool {
        let before = self.clone();
        let mut seen = std::collections::HashSet::new();
        for col in &mut self.columns {
            let active_kind = col.active_kind();
            let mut next = Vec::with_capacity(col.tabs.len());
            for kind in std::mem::take(&mut col.tabs) {
                if kind.is_retired() {
                    continue;
                }
                if seen.insert(kind) {
                    next.push(kind);
                }
            }
            col.tabs = next;
            col.active = match active_kind {
                Some(kind) => col
                    .tabs
                    .iter()
                    .position(|&k| k == kind)
                    .unwrap_or(col.active.min(col.tabs.len().saturating_sub(1))),
                None => col.active.min(col.tabs.len().saturating_sub(1)),
            };
            if !col.height_weight.is_finite() || col.height_weight <= 0.0 {
                col.height_weight = 1.0;
            } else {
                col.height_weight = col.height_weight.clamp(0.05, 1000.0);
            }
        }
        self.columns.retain(|c| !c.tabs.is_empty());
        *self != before
    }

    /// 补齐单个缺失的选项卡；返回是否新增。
    fn ensure_kind(&mut self, kind: PanelKind) -> bool {
        if self.contains(kind) {
            return false;
        }
        match self.sibling_column(kind) {
            Some(i) => {
                let active_kind = self.columns[i].active_kind();
                self.move_tab(kind, i, usize::MAX);
                // 补齐旧版缺失标签不能抢占用户原来的活动页。
                if let Some(ak) = active_kind
                    && let Some(pos) = self.columns[i].tabs.iter().position(|&k| k == ak)
                {
                    self.columns[i].active = pos;
                }
            }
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
            PanelKind::Smart
            | PanelKind::Notes
            | PanelKind::Mirinae
            | PanelKind::Humanize
            | PanelKind::RiffTask
            | PanelKind::WarpTask
            | PanelKind::QuantizeTask
            | PanelKind::SplitTask => &[
                PanelKind::Summary,
                PanelKind::Selection,
                PanelKind::Track,
                PanelKind::Notes,
                PanelKind::Mirinae,
            ],
            PanelKind::Batch | PanelKind::ProjectTree | PanelKind::Unknown => return None,
        };
        self.columns
            .iter()
            .position(|c| siblings.iter().any(|s| c.tabs.contains(s)))
    }

    /// 把某选项卡从所有栏移除；返回其原所属栏下标。
    ///
    /// 移除后空栏被删除；允许布局暂时为空（跨侧栏拖动把本侧最后一个面板
    /// 带走时，本侧可以没有栏）。
    pub fn take_tab(&mut self, kind: PanelKind) -> Option<usize> {
        let mut removed_from = None;
        for (i, col) in self.columns.iter_mut().enumerate() {
            if let Some(pos) = col.tabs.iter().position(|&k| k == kind) {
                let was_active = col.active_kind() == Some(kind) || col.active == pos;
                col.tabs.remove(pos);
                if was_active {
                    // 删除活动页时按身份定位相邻有效页（优先右侧后继，再左侧前驱）。
                    col.active = pos.min(col.tabs.len().saturating_sub(1));
                } else if pos < col.active {
                    col.active -= 1;
                }
                col.active = col.active.min(col.tabs.len().saturating_sub(1));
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
    pub fn insert_tab(&mut self, kind: PanelKind, column_idx: usize, insert_idx: usize) {
        // 同一布局内同类至多一份：已存在时先移走（保留其原权重/收起状态的组）。
        if self.contains(kind) {
            self.take_tab(kind);
        }
        if kind.is_retired() {
            return;
        }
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

    /// 查找标签所在 `(组下标, 标签下标)`。
    pub fn find_tab(&self, kind: PanelKind) -> Option<(usize, usize)> {
        self.columns
            .iter()
            .enumerate()
            .find_map(|(ci, c)| c.tabs.iter().position(|&k| k == kind).map(|ti| (ci, ti)))
    }

    /// 向指定组追加标签；组越界时新建组。返回实际 `(组, 标签)`。
    pub fn add_tab(&mut self, kind: PanelKind, column_idx: usize) -> Option<(usize, usize)> {
        if kind.is_retired() {
            return None;
        }
        if let Some(pos) = self.find_tab(kind) {
            self.columns[pos.0].active = pos.1;
            return Some(pos);
        }
        if self.columns.is_empty() {
            self.columns.push(PanelColumn::single(kind));
            return Some((0, 0));
        }
        let ci = column_idx.min(self.columns.len() - 1);
        let pos = self.columns[ci].tabs.len();
        self.columns[ci].tabs.push(kind);
        self.columns[ci].active = pos;
        Some((ci, pos))
    }

    /// 新建一个只含 `kind` 的组（若 `kind` 已在别处则先移除），插入 `at` 位置。
    /// 返回新组轨迹下标。
    pub fn add_group_with(&mut self, kind: PanelKind, at: usize) -> Option<usize> {
        if kind.is_retired() {
            return None;
        }
        if let Some((ci, _)) = self.find_tab(kind) {
            self.take_tab(kind);
            let adjusted = if ci < at { at.saturating_sub(1) } else { at };
            let at = adjusted.min(self.columns.len());
            self.columns.insert(
                at,
                PanelColumn {
                    tabs: vec![kind],
                    active: 0,
                    height_weight: 1.0,
                    collapsed: false,
                },
            );
            return Some(at);
        }
        let at = at.min(self.columns.len());
        self.columns.insert(
            at,
            PanelColumn {
                tabs: vec![kind],
                active: 0,
                height_weight: 1.0,
                collapsed: false,
            },
        );
        Some(at)
    }

    /// 移除标签；组因此为空时自动移除该组。
    pub fn remove_tab(&mut self, kind: PanelKind) -> bool {
        self.take_tab(kind).is_some()
    }

    /// 调整组的上下顺序（`to` 按移动前语义夹取）。
    pub fn move_column(&mut self, from: usize, to: usize) -> bool {
        if from >= self.columns.len() {
            return false;
        }
        let to = to.min(self.columns.len().saturating_sub(1));
        if from == to {
            return false;
        }
        let col = self.columns.remove(from);
        self.columns.insert(to, col);
        true
    }

    /// 是否全部组都已收起（没有组时返回 false）。
    pub fn all_collapsed(&self) -> bool {
        !self.columns.is_empty() && self.columns.iter().all(|c| c.collapsed)
    }

    /// 收起/展开全部组；返回是否改动。
    pub fn set_all_collapsed(&mut self, collapsed: bool) -> bool {
        let mut changed = false;
        for col in &mut self.columns {
            if col.collapsed != collapsed {
                col.collapsed = collapsed;
                changed = true;
            }
        }
        changed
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
                    collapsed: false,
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
                    collapsed: false,
                },
                PanelColumn {
                    tabs: vec![PanelKind::Summary, PanelKind::Song],
                    active: 0,
                    height_weight: 1.0,
                    collapsed: false,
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
                    collapsed: false,
                },
                PanelColumn {
                    tabs: vec![PanelKind::History, PanelKind::Summary],
                    active: 0,
                    height_weight: 1.0,
                    collapsed: false,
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
                    collapsed: false,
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
                    collapsed: false,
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
        for kind in PanelKind::LEGACY_SIDEBAR {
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
                    collapsed: false,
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
                collapsed: false,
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
                    collapsed: false,
                },
                PanelColumn {
                    tabs: vec![PanelKind::EventBrowser, PanelKind::Layers],
                    active: 0,
                    height_weight: 1.0,
                    collapsed: false,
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
                    collapsed: false,
                },
            ],
        };
        let mut left = default_left_layout();
        let mut right = old_right;
        assert!(migrate_side_pools(&mut left, &mut right));
        assert_eq!(left, default_left_layout());
        assert_eq!(right, RightPanelLayout::default());
        for kind in PanelKind::LEGACY_SIDEBAR {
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

    #[test]
    fn sanitize_repairs_unknown_weights_active_and_duplicates_without_reviving_tabs() {
        let mut l: RightPanelLayout = serde_json::from_str(
            r#"{
                "columns": [
                    {"tabs": ["Track", "UnknownFuture", "Track", "Batch"], "active": 9, "height_weight": -2.0},
                    {"tabs": ["Summary"], "active": 0, "height_weight": 0.0},
                    {"tabs": ["ProjectTree"], "active": 0, "height_weight": 1.0},
                    {"tabs": [], "active": 0, "height_weight": 1.0}
                ]
            }"#,
        )
        .expect("未知面板类型不得让整份布局解析失败");
        let before_left = default_left_layout();
        let mut right = l.clone();
        let mut left = before_left;
        assert!(l.contains(PanelKind::Unknown));
        l.sanitize();
        assert_eq!(l.columns.len(), 2);
        assert_eq!(l.columns[0].tabs, vec![PanelKind::Track]);
        assert_eq!(l.columns[0].active, 0);
        assert_eq!(l.columns[0].height_weight, 1.0);
        assert_eq!(l.columns[1].tabs, vec![PanelKind::Summary]);
        // 不复活用户删除的任何可选页。
        assert!(!l.contains(PanelKind::Soundfont));
        assert!(!l.contains(PanelKind::History));
        let _ = &mut right;
        normalize_side_pools(&mut left, &mut right);
        assert!(!left.contains(PanelKind::Unknown));
    }

    #[test]
    fn empty_layout_is_preserved_through_normalize_and_removes_last_removes_group() {
        let mut left = RightPanelLayout {
            columns: Vec::new(),
        };
        let mut right = RightPanelLayout::default();
        assert!(!normalize_side_pools(&mut left, &mut right));
        assert!(left.columns.is_empty());
        // 用户主动删空旧版 v1 布局，升级 v2 不得补回默认面板。
        let mut settings = crate::audio_settings::LayoutSettings {
            side_pool_layout_version: 1,
            left_panel_layout: RightPanelLayout {
                columns: Vec::new(),
            },
            right_panel_layout: RightPanelLayout {
                columns: vec![PanelColumn {
                    tabs: vec![PanelKind::Track],
                    active: 0,
                    height_weight: 1.0,
                    collapsed: false,
                }],
            },
            ..Default::default()
        };
        settings.migrate_panel_layout();
        assert!(settings.left_panel_layout.columns.is_empty());
        assert_eq!(settings.side_pool_layout_version, 2);
        assert!(!settings.right_panel_layout.contains(PanelKind::Summary));
        let changed = settings.right_panel_layout.remove_tab(PanelKind::Track);
        assert!(changed);
        assert!(settings.right_panel_layout.columns.is_empty());
        assert!(
            !settings
                .right_panel_layout
                .columns
                .iter()
                .any(|c| c.tabs.is_empty())
        );
    }

    #[test]
    fn remove_active_tab_selects_by_identity_not_left_shifted_index() {
        let mut l = RightPanelLayout {
            columns: vec![PanelColumn {
                tabs: vec![
                    PanelKind::Track,
                    PanelKind::Channel,
                    PanelKind::Summary,
                    PanelKind::Song,
                ],
                active: 3,
                height_weight: 1.0,
                collapsed: false,
            }],
        };
        assert!(l.remove_tab(PanelKind::Channel));
        assert_eq!(l.columns[0].active_kind(), Some(PanelKind::Song));
        assert_eq!(l.columns[0].active, 2);
        assert!(l.set_active(PanelKind::Summary));
        assert_eq!(l.columns[0].active_kind(), Some(PanelKind::Summary));
    }

    #[test]
    fn group_operations_reorder_and_collapse_preserve_weights() {
        let mut l = RightPanelLayout {
            columns: vec![
                PanelColumn {
                    tabs: vec![PanelKind::Track],
                    active: 0,
                    height_weight: 2.0,
                    collapsed: false,
                },
                PanelColumn {
                    tabs: vec![PanelKind::Summary],
                    active: 0,
                    height_weight: 0.75,
                    collapsed: false,
                },
            ],
        };
        assert!(l.move_column(0, 1));
        assert_eq!(l.columns[0].active_kind(), Some(PanelKind::Summary));
        assert_eq!(l.columns[0].height_weight, 0.75);
        assert_eq!(l.columns[1].height_weight, 2.0);
        assert!(l.set_all_collapsed(true));
        assert!(l.all_collapsed());
        assert_eq!(l.columns[0].height_weight, 0.75);
        assert!(l.set_all_collapsed(false));
        assert!(!l.all_collapsed());
        let ci = l.add_group_with(PanelKind::Notes, 1).unwrap();
        assert_eq!(ci, 1);
        assert_eq!(l.columns.len(), 3);
        assert_eq!(l.columns[1].tabs, vec![PanelKind::Notes]);
        assert!(!l.columns[1].collapsed);
    }

    #[test]
    fn migration_preserves_custom_order_active_weight_and_hud_preferences() {
        let json = r#"{
            "side_pool_layout_version": 0,
            "left_panel_layout": {"columns": [
                {"tabs": ["History", "Layers"], "active": 1, "height_weight": 2.5}
            ]},
            "right_panel_layout": {"columns": [
                {"tabs": ["Channel", "Track", "EventBrowser"], "active": 1, "height_weight": 1.7},
                {"tabs": ["Selection", "Summary"], "active": 1, "height_weight": 0.8}
            ]},
            "edit_hud": {
                "corner": "bottom_left", "fixed": true, "collapsed": true,
                "hidden": false, "show_resting": false, "hud_v2": true
            }
        }"#;
        let mut settings: crate::audio_settings::LayoutSettings =
            serde_json::from_str(json).expect("旧配置可读");
        assert!(settings.migrate_panel_layout());
        assert_eq!(settings.side_pool_layout_version, SIDE_POOL_SCHEMA_VERSION);
        assert_eq!(
            settings.left_panel_layout.columns[0].tabs,
            vec![PanelKind::History, PanelKind::Layers, PanelKind::Soundfont]
        );
        assert_eq!(
            settings.left_panel_layout.columns[0].active_kind(),
            Some(PanelKind::Layers)
        );
        assert_eq!(settings.left_panel_layout.columns[0].height_weight, 2.5);
        assert_eq!(
            settings.right_panel_layout.columns[0].tabs,
            vec![
                PanelKind::Channel,
                PanelKind::Track,
                PanelKind::EventBrowser
            ]
        );
        assert_eq!(
            settings.right_panel_layout.columns[0].active_kind(),
            Some(PanelKind::Track)
        );
        assert_eq!(settings.right_panel_layout.columns[0].height_weight, 1.7);
        assert_eq!(
            settings.right_panel_layout.columns[1].active_kind(),
            Some(PanelKind::Summary)
        );
        assert_eq!(settings.right_panel_layout.columns[1].height_weight, 0.8);
        assert_eq!(
            settings.edit_hud.corner,
            crate::audio_settings::layout::EditHudCorner::BottomLeft
        );
        assert!(
            settings.edit_hud.fixed
                && settings.edit_hud.collapsed
                && !settings.edit_hud.show_resting
        );
        let snapshot = settings.clone();
        assert!(!settings.migrate_panel_layout(), "重复迁移必须幂等");
        assert_eq!(settings, snapshot);
        for kind in PanelKind::LEGACY_SIDEBAR {
            let n = usize::from(settings.left_panel_layout.contains(kind))
                + usize::from(settings.right_panel_layout.contains(kind));
            assert_eq!(n, 1, "迁移后左右合计唯一: {kind:?}");
        }
    }
}
