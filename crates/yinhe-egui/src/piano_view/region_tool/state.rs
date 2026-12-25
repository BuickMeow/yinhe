//! 区域工具瞬态状态：显式当前手势、目标绑定与 UI 记忆。

use eframe::egui;
use yinhe_editor_core::region::{Pt, Region};
use yinhe_editor_core::region_draft::RegionDraftSnapshot;
use yinhe_editor_core::region_edit::EdgeLink;
use yinhe_types::RegionId;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum HandleSide {
    In,
    Out,
}

#[derive(Clone, Debug)]
pub(crate) enum RegionDrag {
    Anchor {
        index: usize,
        start_mouse: (f32, f32),
        origin: Region,
        links: Vec<EdgeLink>,
    },
    Handle {
        index: usize,
        side: HandleSide,
        start_mouse: (f32, f32),
        press_free: Pt,
        origin: Region,
        links: Vec<EdgeLink>,
    },
    NewAnchor {
        index: usize,
        start_mouse: (f32, f32),
        press_free: Pt,
        /// 添加锚点之前的草稿快照（用于一次落笔一条草稿历史）。
        before: RegionDraftSnapshot,
    },
    Segment {
        seg: usize,
        t: f64,
        start_mouse: (f32, f32),
        press_free: Pt,
        origin: Region,
        links: Vec<EdgeLink>,
    },
    MoveRegion {
        start_mouse: (f32, f32),
        press_free: Pt,
        origin: Region,
        links: Vec<EdgeLink>,
    },
    Quick {
        start: Pt,
        start_mouse: (f32, f32),
        active: bool,
    },
}

impl RegionDrag {
    pub(crate) fn origin(&self) -> Option<(&Region, &Vec<EdgeLink>)> {
        match self {
            Self::Anchor { origin, links, .. }
            | Self::Handle { origin, links, .. }
            | Self::Segment { origin, links, .. }
            | Self::MoveRegion { origin, links, .. } => Some((origin, links)),
            _ => None,
        }
    }
}

/// 一次拖动手势绑定的目标身份：文档、轨道、力度、PPQ 与当前对象。
///
/// 中途切换写入轨或文档不得改变提交目标；提交前再次校验这些字段。
#[derive(Clone, Debug)]
pub(crate) struct ActiveDrag {
    pub doc_id: u64,
    /// 编辑已有区域时的 RegionId；草稿/快速新建为 None。
    pub region_id: Option<RegionId>,
    /// 固定目标轨（快速创建/草稿）；已有区域编辑为区域自身轨道。
    pub track: u16,
    pub velocity: u8,
    pub ppq: u32,
    pub kind: RegionDrag,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HoverKind {
    Anchor(usize),
    Handle(usize, HandleSide),
    Edge(usize),
    Interior,
    Blank,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct RegionMemory {
    pub drag: Option<ActiveDrag>,
    pub drawing: bool,
    pub selected_anchor: Option<usize>,
    pub active_edge: Option<usize>,
    pub hover: Option<HoverKind>,
    pub doc_id: u64,
}

pub(crate) enum RegionHit {
    Handle(usize, HandleSide),
    Anchor(usize),
    Segment(usize, f64),
}

pub(crate) fn mem_id(ui: &egui::Ui) -> egui::Id {
    ui.scope_id().with("region_tool")
}

pub(crate) fn load_mem(ui: &egui::Ui) -> RegionMemory {
    ui.data_mut(|d| d.get_persisted(mem_id(ui)).unwrap_or_default())
}

pub(crate) fn save_mem(ui: &egui::Ui, mem: &RegionMemory) {
    ui.data_mut(|d| d.insert_persisted(mem_id(ui), mem.clone()));
}

pub(crate) fn is_drawing(ui: &egui::Ui) -> bool {
    load_mem(ui).drawing
}
