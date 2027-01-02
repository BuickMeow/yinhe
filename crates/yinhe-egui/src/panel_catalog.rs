//! 面板内容目录：名称、图标、分类、关键字、容器许可和命令身份的唯一来源。
//!
//! 侧栏 Dock、HUD 标签/首页、自定义面板窗口和 macOS 菜单共享这里的条目；
//! 任务条目引用 `PanelKind`，动作条目引用 `EditAction` / `Tool`，不另建映射表。
//! 浏览与执行严格分开：目录项只携带目标，真正执行由宿主统一目标判定。

use std::borrow::Cow;

use egui_material_icons::MaterialIcon;
use egui_material_icons::icons::*;
use rust_i18n::t;
use yinhe_editor_core::right_panel_layout::PanelKind;

use crate::edit_action::EditAction;
use crate::tool::Tool;

/// 首页分类（顺序即显示顺序）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CatalogCategory {
    InfoStats,
    NoteEdit,
    Transform,
    Mirinae,
    BrowseManage,
}

impl CatalogCategory {
    pub(crate) const ALL: [Self; 5] = [
        Self::InfoStats,
        Self::NoteEdit,
        Self::Transform,
        Self::Mirinae,
        Self::BrowseManage,
    ];

    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::InfoStats => "panel.category.info_stats",
            Self::NoteEdit => "panel.category.note_edit",
            Self::Transform => "panel.category.transform",
            Self::Mirinae => "panel.category.mirinae",
            Self::BrowseManage => "panel.category.browse_manage",
        }
    }
}

/// 稳定目录身份（持久化到最近使用，不保存本地化文本或运行时对象）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CatalogId {
    Panel(PanelKind),
    Action(EditAction),
    Tool(Tool),
    BatchDialog,
}

impl CatalogId {
    pub(crate) fn stable_id(self) -> String {
        match self {
            Self::Panel(kind) => format!("panel.{}", panel_id(kind)),
            Self::Action(action) => format!("action.{}", action.action_id()),
            Self::Tool(tool) => format!("tool.{}", tool.action_id()),
            Self::BatchDialog => "dialog.batch".to_string(),
        }
    }

    pub(crate) fn from_stable_id(id: &str) -> Option<Self> {
        if let Some(rest) = id.strip_prefix("panel.") {
            return panel_from_id(rest).map(Self::Panel);
        }
        if let Some(rest) = id.strip_prefix("action.") {
            return EditAction::ALL
                .into_iter()
                .find(|a| a.action_id() == rest)
                .map(Self::Action);
        }
        if let Some(rest) = id.strip_prefix("tool.") {
            return crate::tool::ALL_TOOLS
                .into_iter()
                .find(|a| a.action_id() == rest)
                .map(Self::Tool);
        }
        (id == "dialog.batch").then_some(Self::BatchDialog)
    }
}

/// 面板稳定英文身份（用于最近使用和配置测试；不随界面语言变化）。
pub(crate) fn panel_id(kind: PanelKind) -> &'static str {
    match kind {
        PanelKind::Track => "track",
        PanelKind::Channel => "channel",
        PanelKind::Batch => "batch",
        PanelKind::Layers => "layers",
        PanelKind::Soundfont => "soundfont",
        PanelKind::ProjectTree => "project_tree",
        PanelKind::EventBrowser => "event_browser",
        PanelKind::History => "history",
        PanelKind::Summary => "summary",
        PanelKind::Song => "song",
        PanelKind::Selection => "selection",
        PanelKind::Smart => "smart",
        PanelKind::Notes => "notes",
        PanelKind::Mirinae => "mirinae",
        PanelKind::Humanize => "humanize",
        PanelKind::RiffTask => "riff_task",
        PanelKind::WarpTask => "warp_task",
        PanelKind::QuantizeTask => "quantize_task",
        PanelKind::SplitTask => "split_task",
        PanelKind::Unknown => "unknown",
    }
}

fn panel_from_id(id: &str) -> Option<PanelKind> {
    PanelKind::ALL.into_iter().find(|k| panel_id(*k) == id)
}

/// 执行方式：浏览不触发编辑；立即改谱动作必须经显式二次执行控件。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CatalogSafety {
    /// 打开页面/导航。
    Page,
    /// 任务页面；从目录打开可用目标时显式进入任务，固定标签本身不启动。
    Task,
    /// 激活工具。
    Tool,
    /// 打开独立对话框。
    Dialog,
    /// 立即改谱/改选区命令：只能显式点击执行控件，点击/Enter 目录项不执行。
    Immediate,
}

/// 一个目录条目的全部静态元数据。
#[derive(Clone, Copy, Debug)]
pub(crate) struct CatalogEntry {
    pub id: CatalogId,
    pub label_key: &'static str,
    pub icon: MaterialIcon,
    pub category: CatalogCategory,
    pub hud: bool,
    pub pinnable: bool,
    pub safety: CatalogSafety,
    pub action_id: &'static str,
    pub needs_selection: bool,
    pub keywords: &'static [&'static str],
}

impl CatalogEntry {
    pub(crate) fn label(&self) -> String {
        let key = self.label_key;
        t!(key).to_string()
    }

    pub(crate) fn stable_id(&self) -> String {
        self.id.stable_id()
    }

    /// 面板类型（仅 Panel 条目）。
    pub(crate) fn panel_kind(&self) -> Option<PanelKind> {
        match self.id {
            CatalogId::Panel(kind) => Some(kind),
            _ => None,
        }
    }

    pub(crate) fn matches_query(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return true;
        }
        let label = self.label().to_lowercase();
        if label.contains(&q) || self.stable_id().contains(&q) {
            return true;
        }
        self.keywords
            .iter()
            .any(|kw| kw.to_lowercase().contains(&q))
    }
}

/// 统一的 PanelKind 图标（侧栏、HUD、目录、自定义窗口共用）。
pub(crate) fn panel_icon(kind: PanelKind) -> MaterialIcon {
    match kind {
        PanelKind::Track => ICON_TUNE,
        PanelKind::Channel => ICON_DASHBOARD,
        PanelKind::Batch => ICON_CHECKLIST,
        PanelKind::Layers => ICON_LAYERS,
        PanelKind::Soundfont => ICON_LIBRARY_MUSIC,
        PanelKind::ProjectTree => ICON_ACCOUNT_TREE,
        PanelKind::EventBrowser => ICON_EVENT_NOTE,
        PanelKind::History => ICON_HISTORY,
        PanelKind::Summary => ICON_QUERY_STATS,
        PanelKind::Song => ICON_MUSIC_NOTE,
        PanelKind::Selection => ICON_SELECT_ALL,
        PanelKind::Smart => ICON_TUNE,
        PanelKind::Notes => ICON_EDIT,
        PanelKind::Mirinae => ICON_PENTAGON,
        PanelKind::Humanize => ICON_PERSON,
        PanelKind::RiffTask => ICON_WEB_STORIES,
        PanelKind::WarpTask => ICON_TIMELINE,
        PanelKind::QuantizeTask => ICON_STRAIGHTEN,
        PanelKind::SplitTask => ICON_CONTENT_CUT,
        PanelKind::Unknown => ICON_INFO,
    }
}

fn panel_category(kind: PanelKind) -> CatalogCategory {
    match kind {
        PanelKind::Summary
        | PanelKind::Song
        | PanelKind::Selection
        | PanelKind::Smart
        | PanelKind::Track => CatalogCategory::InfoStats,
        PanelKind::Notes | PanelKind::Humanize | PanelKind::QuantizeTask | PanelKind::SplitTask => {
            CatalogCategory::NoteEdit
        }
        PanelKind::RiffTask | PanelKind::WarpTask => CatalogCategory::Transform,
        PanelKind::Mirinae => CatalogCategory::Mirinae,
        PanelKind::Channel
        | PanelKind::Layers
        | PanelKind::Soundfont
        | PanelKind::EventBrowser
        | PanelKind::History
        | PanelKind::Batch
        | PanelKind::ProjectTree
        | PanelKind::Unknown => CatalogCategory::BrowseManage,
    }
}

fn panel_entry(kind: PanelKind) -> Option<CatalogEntry> {
    if kind.is_retired() {
        return None;
    }
    let keywords: &'static [&'static str] = match kind {
        PanelKind::Smart => &["智能属性", "属性", "smart", "properties", "context", "自动"],
        PanelKind::Notes => &[
            "音符属性",
            "音符",
            "note",
            "notes",
            "velocity",
            "gate",
            "力度",
            "时值",
            "音高",
            "时间",
        ],
        PanelKind::Mirinae => &[
            "mirinae",
            "区域",
            "区域属性",
            "线",
            "region",
            "捏线",
            "网格",
            "渐变",
            "力度渐变",
        ],
        PanelKind::Summary => &["工程统计", "统计", "音轨统计", "summary", "statistics"],
        PanelKind::Song => &["歌曲统计", "工程信息", "song", "project", "ppq"],
        PanelKind::Selection => &["选框统计", "选区统计", "selection"],
        PanelKind::Track => &["音轨属性", "轨道属性", "track"],
        PanelKind::Channel => &["通道属性", "通道", "channel", "midi"],
        PanelKind::EventBrowser => &["事件表", "事件浏览器", "事件", "event", "events"],
        PanelKind::History => &["历史记录", "历史", "history", "undo"],
        PanelKind::Layers => &["图层", "layer", "layers"],
        PanelKind::Soundfont => &["音色库", "sfz", "soundfont"],
        PanelKind::Humanize => &["类人化", "humanize", "随机", "力度", "gate"],
        PanelKind::RiffTask => &["riff", "重复", "精确重复", "riff task", "循环"],
        PanelKind::WarpTask => &["时间渐变", "渐变", "warp", "弯曲", "bend", "时间曲线"],
        PanelKind::QuantizeTask => &[
            "量化",
            "量化选中音符",
            "量化档位",
            "quantize",
            "网格",
            "时值",
            "长度",
        ],
        PanelKind::SplitTask => &["参数化切分", "切分", "分割", "split", "等分", "占空比"],
        PanelKind::Batch | PanelKind::ProjectTree | PanelKind::Unknown => return None,
    };
    let safety = if kind.is_task() {
        CatalogSafety::Task
    } else {
        CatalogSafety::Page
    };
    Some(CatalogEntry {
        id: CatalogId::Panel(kind),
        label_key: kind.label_key(),
        icon: panel_icon(kind),
        category: panel_category(kind),
        hud: kind.allows_hud(),
        pinnable: true,
        safety,
        action_id: match kind {
            PanelKind::Humanize => "humanize",
            PanelKind::RiffTask => "riff_task",
            PanelKind::WarpTask => "warp_task",
            PanelKind::QuantizeTask => "quantize_notes",
            PanelKind::SplitTask => "split_notes",
            _ => "",
        },
        needs_selection: kind.is_task(),
        keywords,
    })
}

fn action_entry(action: EditAction) -> Option<CatalogEntry> {
    // 任务已由对应 PanelKind 条目承载，避免同一功能出现两条。
    if matches!(
        action,
        EditAction::Humanize
            | EditAction::RiffTask
            | EditAction::WarpTask
            | EditAction::QuantizeNotes
            | EditAction::SplitNotes
    ) {
        return None;
    }
    let category = match action {
        EditAction::RasterizeRegions => CatalogCategory::Mirinae,
        EditAction::RiffTask
        | EditAction::WarpTask
        | EditAction::FlipHorizontal
        | EditAction::FlipVertical
        | EditAction::LengthDouble
        | EditAction::LengthHalf
        | EditAction::TransposeUp
        | EditAction::TransposeDown
        | EditAction::MirrorCopyHorizontal
        | EditAction::MirrorCopyVertical
        | EditAction::FillGaps
        | EditAction::MergeNotes
        | EditAction::Duplicate => CatalogCategory::Transform,
        EditAction::OverlapRemover
        | EditAction::Copy
        | EditAction::Paste
        | EditAction::PasteAtOriginal
        | EditAction::PasteFlipped
        | EditAction::SelectAll
        | EditAction::Deselect
        | EditAction::SelectNotesOnly
        | EditAction::FilterSelection
        | EditAction::Undo
        | EditAction::Redo => CatalogCategory::BrowseManage,
        _ => CatalogCategory::NoteEdit,
    };
    let immediate = !matches!(
        action,
        EditAction::Undo
            | EditAction::Redo
            | EditAction::Copy
            | EditAction::SelectAll
            | EditAction::Deselect
            | EditAction::SelectNotesOnly
            | EditAction::FilterSelection
    );
    let safety = if action == EditAction::OverlapRemover {
        CatalogSafety::Dialog
    } else if immediate {
        CatalogSafety::Immediate
    } else {
        CatalogSafety::Page
    };
    let keywords: &'static [&'static str] = match action {
        EditAction::GridSplit => &["网格切割", "grid split", "网格分割", "切分"],
        EditAction::RasterizeRegions => &["栅格化", "转换成音符", "rasterize"],
        EditAction::OverlapRemover => &["去重", "音符去重", "overlap", "or"],
        EditAction::MirrorCopyHorizontal | EditAction::MirrorCopyVertical => {
            &["镜像", "镜像复制", "mirror", "复制"]
        }
        EditAction::FlipHorizontal | EditAction::FlipVertical => &["翻转", "镜像", "flip"],
        EditAction::Delete => &["删除", "delete"],
        EditAction::Cut => &["剪切", "cut"],
        EditAction::Copy => &["拷贝", "复制", "copy"],
        _ => &[],
    };
    let label_key = action.label_key();
    let needs_selection = action.needs_selection();

    Some(CatalogEntry {
        id: CatalogId::Action(action),
        label_key,
        icon: action.icon(),
        category,
        hud: false,
        pinnable: false,
        safety,
        action_id: action.action_id(),
        needs_selection,
        keywords,
    })
}

fn tool_entry(tool: Tool) -> CatalogEntry {
    let keywords: &'static [&'static str] = match tool {
        Tool::Scissors => &["剪刀", "切", "scissors", "split"],
        Tool::Line => &[
            "区域工具",
            "区域",
            "mirinae",
            "line",
            "捏线",
            "网格",
            "渐变",
        ],
        Tool::Transform => &["变换", "缩放", "transform"],
        Tool::Riff => &["riff", "riff 工具", "重复"],
        Tool::Select => &["选择", "框选", "select"],
        Tool::SelectVertical => &["垂直选择", "整列", "select vertical"],
        Tool::Pan => &["手形", "平移", "pan"],
        Tool::Pencil => &["铅笔", "绘制", "pencil"],
        Tool::Eraser => &["橡皮擦", "擦除", "eraser"],
        Tool::Brush => &["刷子", "刷", "brush"],
    };
    CatalogEntry {
        id: CatalogId::Tool(tool),
        label_key: tool.label_key(),
        icon: tool.icon(),
        category: if tool == Tool::Line {
            CatalogCategory::Mirinae
        } else if matches!(tool, Tool::Transform | Tool::Riff) {
            CatalogCategory::Transform
        } else {
            CatalogCategory::NoteEdit
        },
        hud: false,
        pinnable: false,
        safety: CatalogSafety::Tool,
        action_id: tool.action_id(),
        needs_selection: false,
        keywords,
    }
}

/// 全部目录项（唯一来源）。面板、动作、工具逐一穷举生成，顺序稳定。
pub(crate) fn all_entries() -> Vec<CatalogEntry> {
    let mut out = Vec::new();
    for kind in PanelKind::ALL {
        if let Some(entry) = panel_entry(kind) {
            out.push(entry);
        }
    }
    for action in EditAction::ALL {
        if let Some(entry) = action_entry(action) {
            out.push(entry);
        }
    }
    for tool in crate::tool::ALL_TOOLS {
        out.push(tool_entry(tool));
    }
    out.push(CatalogEntry {
        id: CatalogId::BatchDialog,
        label_key: "panel.tab.batch",
        icon: ICON_CHECKLIST,
        category: CatalogCategory::BrowseManage,
        hud: false,
        pinnable: false,
        safety: CatalogSafety::Dialog,
        action_id: "",
        needs_selection: false,
        keywords: &["批处理", "batch", "批量"],
    });
    out
}

pub(crate) fn entry_for_id(id: CatalogId) -> Option<CatalogEntry> {
    all_entries().into_iter().find(|e| e.id == id)
}

pub(crate) fn entry_for_stable(stable: &str) -> Option<CatalogEntry> {
    entry_for_id(CatalogId::from_stable_id(stable)?)
}

/// 可用性判定输入：只读取原目标规则结果，不在目录内重新扫描选区或统计。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CatalogAvailabilityInput {
    pub has_doc: bool,
    /// 当前是否有可用于编辑动作的选区（PR/AR 原判定）。
    pub selection_available: bool,
    /// 已有未完成任务（需先应用/取消）。
    pub task_active: bool,
    /// 录制/模态/文本输入阻塞编辑命令。
    pub commands_blocked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CatalogAvailability {
    pub enabled: bool,
    pub reason: Option<Cow<'static, str>>,
}

impl CatalogAvailability {
    fn enabled() -> Self {
        Self {
            enabled: true,
            reason: None,
        }
    }

    fn disabled(reason: impl Into<Cow<'static, str>>) -> Self {
        Self {
            enabled: false,
            reason: Some(reason.into()),
        }
    }
}

/// 按原目标规则统一计算可用性及原因；命中失败用悬停/焦点提示，不在标题下加说明。
pub(crate) fn availability(
    entry: &CatalogEntry,
    input: CatalogAvailabilityInput,
) -> CatalogAvailability {
    match entry.safety {
        CatalogSafety::Page => CatalogAvailability::enabled(),
        CatalogSafety::Tool => {
            if input.has_doc {
                CatalogAvailability::enabled()
            } else {
                CatalogAvailability::disabled(t!("catalog.reason.no_document").to_string())
            }
        }
        CatalogSafety::Dialog => {
            if input.has_doc {
                CatalogAvailability::enabled()
            } else {
                CatalogAvailability::disabled(t!("catalog.reason.no_document").to_string())
            }
        }
        CatalogSafety::Task => {
            if !input.has_doc {
                CatalogAvailability::disabled(t!("catalog.reason.no_document").to_string())
            } else if input.task_active {
                CatalogAvailability::disabled(t!("catalog.reason.task_active").to_string())
            } else if entry.needs_selection && !input.selection_available {
                CatalogAvailability::disabled(t!("catalog.reason.no_selection").to_string())
            } else {
                CatalogAvailability::enabled()
            }
        }
        CatalogSafety::Immediate => {
            if !input.has_doc {
                CatalogAvailability::disabled(t!("catalog.reason.no_document").to_string())
            } else if input.commands_blocked {
                CatalogAvailability::disabled(t!("catalog.reason.command_blocked").to_string())
            } else if input.task_active {
                CatalogAvailability::disabled(t!("catalog.reason.task_active").to_string())
            } else if entry.needs_selection && !input.selection_available {
                CatalogAvailability::disabled(t!("catalog.reason.no_selection").to_string())
            } else {
                CatalogAvailability::enabled()
            }
        }
    }
}

/// 去重搜索：搜索态扁平列出，分类态按分类分组。保持目录顺序。
pub(crate) fn search_entries(query: &str, category: Option<CatalogCategory>) -> Vec<CatalogEntry> {
    let mut seen = std::collections::HashSet::new();
    all_entries()
        .into_iter()
        .filter(|e| category.is_none_or(|c| e.category == c))
        .filter(|e| e.matches_query(query))
        .filter(|e| seen.insert(e.id))
        .collect()
}

/// 最近使用更新：成功打开才记录，上限 6，按成功顺序去重，失效身份过滤。
pub(crate) fn push_recent(recent: &mut Vec<String>, stable_id: &str) -> bool {
    if CatalogId::from_stable_id(stable_id).is_none() {
        return false;
    }
    let before = recent.clone();
    recent.retain(|id| id != stable_id && CatalogId::from_stable_id(id).is_some());
    recent.insert(0, stable_id.to_string());
    recent.truncate(6);
    *recent != before
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn catalog_ids_unique_and_all_panels_reachable() {
        let entries = all_entries();
        let mut ids = HashSet::new();
        for e in &entries {
            assert!(ids.insert(e.id), "目录身份重复: {:?}", e.id);
            assert!(!e.label().is_empty());
        }
        for kind in PanelKind::ALL {
            assert!(
                entries.iter().any(|e| e.id == CatalogId::Panel(kind)),
                "目录缺少面板 {kind:?}"
            );
        }
    }

    #[test]
    fn aliases_disambiguate_grid_split_and_quantize() {
        let grid: Vec<_> = search_entries("网格切割", None)
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(grid, vec![CatalogId::Action(EditAction::GridSplit)]);
        let split: Vec<_> = search_entries("参数化切分", None)
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(split, vec![CatalogId::Panel(PanelKind::SplitTask)]);
        let quant: Vec<_> = search_entries("量化档位", None)
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(quant, vec![CatalogId::Panel(PanelKind::QuantizeTask)]);
        let quant2: Vec<_> = search_entries("量化", None)
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(quant2, vec![CatalogId::Panel(PanelKind::QuantizeTask)]);
    }

    #[test]
    fn search_matches_original_terms_and_categories() {
        for term in ["Gate", "Riff", "MIRINAE", "力度", "时值", "切分"] {
            assert!(
                !search_entries(term, None).is_empty(),
                "别名 {term} 应能搜到条目"
            );
        }
        let transform = search_entries("", Some(CatalogCategory::Transform));
        assert!(!transform.is_empty());
        assert!(
            transform
                .iter()
                .all(|e| e.category == CatalogCategory::Transform)
        );
    }

    #[test]
    fn recent_dedupes_caps_and_filters_failed_ids() {
        let mut recent = Vec::new();
        assert!(push_recent(&mut recent, "panel.summary"));
        assert!(push_recent(&mut recent, "panel.quantize_task"));
        assert!(push_recent(&mut recent, "panel.summary"));
        assert_eq!(recent[0], "panel.summary");
        for i in 0..10 {
            let _ = push_recent(
                &mut recent,
                &format!("panel.{}", panel_id(PanelKind::ALL[i])),
            );
        }
        assert!(recent.len() <= 6);
        assert!(!push_recent(&mut recent, "bogus.id"));
        assert!(!push_recent(&mut recent, "action.not_real"));
    }

    #[test]
    fn availability_reports_disabled_reasons() {
        let quant = entry_for_id(CatalogId::Panel(PanelKind::QuantizeTask)).unwrap();
        let off = availability(
            &quant,
            CatalogAvailabilityInput {
                has_doc: true,
                selection_available: false,
                ..Default::default()
            },
        );
        assert!(!off.enabled && off.reason.is_some());
        let on = availability(
            &quant,
            CatalogAvailabilityInput {
                has_doc: true,
                selection_available: true,
                ..Default::default()
            },
        );
        assert!(on.enabled);
        let busy = availability(
            &quant,
            CatalogAvailabilityInput {
                has_doc: true,
                selection_available: true,
                task_active: true,
                ..Default::default()
            },
        );
        assert!(!busy.enabled);
        // 首页/面板浏览无文档也可用。
        let summary = entry_for_id(CatalogId::Panel(PanelKind::Summary)).unwrap();
        assert!(availability(&summary, Default::default()).enabled);
    }

    #[test]
    fn every_immediate_action_requires_explicit_control_not_page_dispatch() {
        for e in all_entries() {
            if matches!(
                e.safety,
                CatalogSafety::Immediate | CatalogSafety::Dialog | CatalogSafety::Task
            ) {
                assert_ne!(e.safety, CatalogSafety::Page);
            }
        }
    }
}
