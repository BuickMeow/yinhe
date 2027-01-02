//! 钢琴卷帘基础类型：事件、自动化上下文、预览请求与反馈通道。

use std::sync::Arc;

use yinhe_types::{AutomationLane, AutomationPanelView, EdgeLink, RegionId, VelocityEdit};

use crate::tool::Tool;
use crate::widgets::selection_actions::SelectionAction;

/// 选区/单音符拖动提交的音高变换与 tick 位移。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteDragDelta {
    pub delta_ticks: i64,
    pub pitch: yinhe_types::PitchShift,
    pub alt: bool,
}

impl NoteDragDelta {
    pub fn chromatic(delta_ticks: i64, delta_keys: i32, alt: bool) -> Self {
        Self {
            delta_ticks,
            pitch: yinhe_types::PitchShift::Semitones(delta_keys),
            alt,
        }
    }
}

/// 自由变换工具提交：时间与音高各自以某个不动边界为锚点按比例缩放。
///
/// `time = Some((anchor_tick, factor))` 表示 `v' = anchor + (v - anchor) * factor`；
/// `pitch = Some((anchor_key, factor))` 同理（音高取整并钳到有效键）。`None` 表示该轴不变。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransformDelta {
    pub time: Option<(f64, f64)>,
    pub pitch: Option<(f32, f32)>,
}

impl TransformDelta {
    pub fn is_identity(&self) -> bool {
        self.time.is_none() && self.pitch.is_none()
    }
}

/// 钢琴卷帘视图对外发出的事件。
pub enum PianoViewEvent {
    SelectionAction(SelectionAction),
    AddNote {
        track: u16,
        note: yinhe_core::NoteEvent,
    },
    EraserDelete {
        t_start: u32,
        t_end: u32,
        key_lo: u8,
        key_hi: u8,
        track_lo: u16,
        track_hi: u16,
    },
    QuickDelete {
        track: u16,
        start_tick: u32,
        key: u8,
    },
    /// 右键拖拽擦除：沿路径批量删除音符，整笔一个 undo。
    QuickErase {
        notes: Vec<(u16, u32, u8)>,
    },
    /// 批量添加音符（刷子绘制）：力度由 App 层填充为该轨记忆力度。
    AddNotes {
        track: u16,
        notes: Vec<yinhe_core::NoteEvent>,
    },
    /// 事件顶栏行（拍号/调号/Tempo/和弦/歌词）编辑：由 App 层落地。
    EventRowsEdit(crate::widgets::event_rows_edit::EventRowEdit),
    /// PR 点击/拖动钢琴键：选中该音轨上此音高范围内的全部音符。
    SelectKeys {
        track: u16,
        key_lo: u8,
        key_hi: u8,
    },
    /// PR 双击钢琴键：取消键选择与 PR 选中。
    ClearKeySelection,
    /// PR Clip 边界拖动：由 App 层落地 resize_clip。
    ClipResize {
        track: u16,
        clip_id: u32,
        start_tick: u32,
        end_tick: u32,
    },
    /// MIRINAE 新增永久区域（快速拖拽或闭合逐点路径后提交）。
    RegionCreate {
        track: u16,
        velocity: u8,
        geometry: yinhe_types::Region,
        links: Vec<EdgeLink>,
    },
    /// MIRINAE 修改已有永久区域（一次完整手势一条工程历史）。
    RegionUpdate {
        id: RegionId,
        geometry: yinhe_types::Region,
        links: Vec<EdgeLink>,
    },
    /// MIRINAE 删除永久区域（清空锚点等结构操作）。
    RegionDelete {
        id: RegionId,
    },
}

/// PR 顶部 Clip 边界行显示的 Active Clip。
pub(crate) struct ClipRowView {
    pub track: u16,
    pub clip: yinhe_core::Clip,
    /// 轨道颜色 RGBA（0..1）。
    pub color: [f32; 4],
}

/// Automation panel 上下文（all-or-nothing：要么全 Some 要么全 None）。
/// 合并 5 个 auto_* 参数，减少 piano_view::show 的参数数量。
pub struct AutomationPanelsCtx<'a> {
    pub panels: &'a mut Vec<AutomationPanelView>,
    pub renderers: &'a mut Vec<(
        yinhe_wgpu::InstanceRenderer,
        crate::render_context::RenderContext,
    )>,
    pub lanes: &'a [AutomationLane],
    /// 渲染用 lanes：所有 PR 可见音轨的 lanes（与音符显示逻辑一致）。
    /// `lanes` 仅为主音轨的编辑目标，渲染不受其限制。
    pub render_lanes: &'a [&'a AutomationLane],
    pub show: &'a mut bool,
    pub wgpu_state: &'a Arc<eframe::egui_wgpu::RenderState>,
}

/// 音符听觉预览请求（UI 交互 → App → 试听会话命令）。
/// 预览音跟随目标音轨的乐器/路由，通道状态按 target_tick 的自动化。
pub(crate) enum PreviewReq {
    /// 在当前 PR 手势会话内播放/替换一组音符预览；`duration_ticks == 0` 为持续音。
    Note(NotePreview),
    /// 结束当前 PR 手势试听会话（只影响 PR，不影响 MIDI 键盘会话）。
    Stop,
}

/// 单个音符的预览参数。
pub(crate) struct NotePreview {
    pub track: u16,
    pub key: u8,
    /// `None` = 用该音轨最近修改力度（default_velocity）。
    pub velocity: Option<u8>,
    /// 目标位置 tick：自动化状态采样点（音符起点）。
    pub target_tick: u32,
    /// 预览时长（tick），0 = 持续音（直到当前试听会话结束）。
    pub duration_ticks: u32,
}

/// 力度拖动实时 ghost：`(start_tick, end_tick, key, track, new_velocity)`。
pub type VelocityGhostNote = (u32, u32, u8, u16, u8);

/// 专项任务预览来源：类人化任务或精确编辑任务。
pub(crate) enum TaskPreviewSource<'a> {
    Humanize(&'a crate::edit_hud::HumanizeTask),
    Precision(&'a crate::edit_hud::PrecisionTask),
}

impl TaskPreviewSource<'_> {
    pub(crate) fn shows_preview(&self) -> bool {
        match self {
            Self::Humanize(task) => task.shows_preview(),
            Self::Precision(task) => task.shows_preview(),
        }
    }

    pub(crate) fn hidden_originals(&self) -> &yinhe_types::HiddenNotes {
        match self {
            Self::Humanize(task) => task.hidden_originals(),
            Self::Precision(task) => task.hidden_originals(),
        }
    }
}

/// 专项任务预览叠加：按当前视口窗口获取 ghost，并隐藏启动目标原件。
pub(crate) struct TaskPreviewOverlay<'a> {
    pub(crate) task: TaskPreviewSource<'a>,
}

impl<'a> TaskPreviewOverlay<'a> {
    pub(crate) fn from_source(task: TaskPreviewSource<'a>) -> Self {
        Self { task }
    }

    #[cfg(test)]
    pub(crate) fn humanize(task: &'a crate::edit_hud::HumanizeTask) -> Self {
        Self {
            task: TaskPreviewSource::Humanize(task),
        }
    }

    /// 记录当前视口窗口（试听按同一可见窗口生成）并返回 `(key_lo, key_hi, tick_lo, tick_hi)`。
    pub(crate) fn record_visible_window(
        &self,
        view: &yinhe_types::PianoRollView,
        content_rect: eframe::egui::Rect,
    ) -> (u8, u8, u32, u32) {
        let (key_lo, key_hi) = view
            .visible_cross_range(view.cross_axis_len(content_rect.width(), content_rect.height()));
        let (tick_lo_f, tick_hi_f) = view
            .visible_main_range(view.main_axis_len(content_rect.width(), content_rect.height()));
        let tick_lo = tick_lo_f.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
        let tick_hi = tick_hi_f.max(0.0).ceil().min(f64::from(u32::MAX)) as u32;
        let tick_hi = tick_hi.max(tick_lo.saturating_add(1));
        let window = (key_lo, key_hi, tick_lo, tick_hi);
        if let TaskPreviewSource::Humanize(task) = self.task {
            task.record_visible_window(window);
        }
        window
    }

    pub(crate) fn ghost_notes_in_window(
        &self,
        key_lo: u8,
        key_hi: u8,
        tick_lo: u32,
        tick_hi: u32,
        model: Option<&yinhe_core::YinModel>,
    ) -> Vec<(u32, u32, u8, u16, u8)> {
        match self.task {
            TaskPreviewSource::Humanize(task) => {
                task.ghost_notes_in_window(key_lo, key_hi, tick_lo, tick_hi)
            }
            TaskPreviewSource::Precision(task) => {
                task.ghost_notes_in_window(key_lo, key_hi, tick_lo, tick_hi, model)
            }
        }
    }

    /// 按当前视口可见时间/音高窗口生成任务 ghost；滚动/缩放后重新裁剪，不保留旧窗口结果。
    #[cfg(test)]
    pub(crate) fn visible_ghosts(
        &self,
        view: &yinhe_types::PianoRollView,
        content_rect: eframe::egui::Rect,
    ) -> Vec<(u32, u32, u8, u16, u8)> {
        let (key_lo, key_hi, tick_lo, tick_hi) = self.record_visible_window(view, content_rect);
        self.ghost_notes_in_window(key_lo, key_hi, tick_lo, tick_hi, None)
    }
}

/// piano_view 给外部的反馈通道（合并多个 &mut 出参）。
/// PR 编辑被阻止的原因（用于非阻塞提示）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrEditBlock {
    /// 没有选择任何音轨。
    NoSelection,
    /// 当前主音轨是 Master（Conductor），不能承载音符/轨道自动化编辑。
    Master,
    /// 主音轨在钢琴卷帘中被隐藏。
    Hidden,
    /// 主音轨已锁定。
    Locked,
    /// 主音轨类型不支持音符编辑（音频轨/文件夹等）。
    Unsupported,
}

impl PrEditBlock {
    /// 按当前选择与 PR 可见/锁定状态判定编辑是否被阻止。
    pub(crate) fn detect(
        track_selected: &std::collections::HashSet<u16>,
        track_visible: &[bool],
        track_locked: &[bool],
        conductor_idx: Option<u16>,
        write_track: Option<u16>,
    ) -> Option<Self> {
        let Some(main) = track_selected.iter().min().copied() else {
            return Some(Self::NoSelection);
        };
        if Some(main) == conductor_idx {
            return Some(Self::Master);
        }
        if !track_visible.get(main as usize).copied().unwrap_or(false) {
            return Some(Self::Hidden);
        }
        if track_locked.get(main as usize).copied().unwrap_or(false) {
            return Some(Self::Locked);
        }
        if write_track != Some(main) {
            return Some(Self::Unsupported);
        }
        None
    }
}

/// 一次被阻止的 PR 编辑尝试：原因 + 触发的工具。
#[derive(Clone, Copy, Debug)]
pub(crate) struct PrBlockedEdit {
    pub reason: PrEditBlock,
    pub tool: Tool,
}

pub struct PianoViewFeedback<'a> {
    pub auto_edit_events: &'a mut Vec<super::automation_panel::AutomationEdit>,
    pub info_content: &'a mut Option<crate::panel_state::InfoContent>,
    pub right_tab: &'a mut Option<crate::panel_state::RightTab>,
    pub automation_drag_ghost: &'a mut Option<(u32, f32)>,
    pub note_drag_delta: &'a mut Option<NoteDragDelta>,
    pub pencil_note_drag: &'a mut Option<yinhe_types::PencilNoteDrag>,
    /// 选框边缘拖动伸缩：(side, delta_ticks)。dt 按量化对齐。
    pub note_resize_delta: &'a mut Option<(yinhe_editor_core::ResizeSide, i64)>,
    /// 选框右缘整体变速：新的时间跨度（tick）。
    pub selection_scale_delta: &'a mut Option<u64>,
    /// 自由变换工具：时间/音高缩放参数。
    pub transform_delta: &'a mut Option<TransformDelta>,
    /// 选框右下角 Riff：`(横向延伸 tick, 纵向延伸 key/轨道数)`。
    pub riff_repeat: &'a mut Option<(i64, i64)>,
    /// 选框时间边纵向拖动：时间渐变 `(t0, t1, bend)`。
    pub selection_warp: &'a mut Option<(f64, f64, f32)>,
    /// 选框下缘纵向拖动：批量力度增量（相对加法）。
    pub selection_velocity_delta: &'a mut Option<i16>,
    /// 力度拖动中的实时 ghost（原位置 + 新力度）。
    pub velocity_ghost_notes: &'a mut Vec<VelocityGhostNote>,
    /// 区域对象整体拖动预览位移 `(delta_ticks, delta_keys)`；None = 无拖动。
    pub region_drag_preview: &'a mut Option<(f64, f64)>,
    pub velocity_edits: &'a mut Vec<(VelocityEdit, u32)>,
    /// 音符听觉预览请求（铅笔新建/拖拽、选框拖拽触发）。
    pub preview_reqs: &'a mut Vec<PreviewReq>,
    /// 无有效编辑目标时尝试操作的非阻塞提示（调用方弹出 toast）。
    pub blocked_edit: &'a mut Option<PrBlockedEdit>,
    /// 本帧有效音乐绘图区（已扣除琴键/标尺/事件行/AM 面板/滚动条）；供编辑 HUD 定位。
    pub view_rect: &'a mut egui::Rect,
    /// 当前文档的新建区域默认参数（草稿初始化用；按值复制避免借用文档）。
    pub region_create_defaults: yinhe_editor_core::edit_state::RegionCreateDefaults,
    /// 活动专项任务预览（None = 无预览或正在原始对比）。
    pub task_preview: Option<TaskPreviewOverlay<'a>>,
}

/// 钢琴卷帘顶部时间标尺高度（占位常量，实际值来自 theme）。
pub const RULER_H: f32 = crate::theme::RULER_H;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn pr_edit_block_reports_each_invalid_target_reason() {
        let selected_none: HashSet<u16> = HashSet::new();
        assert_eq!(
            PrEditBlock::detect(&selected_none, &[true], &[false], Some(0), None),
            Some(PrEditBlock::NoSelection)
        );

        let mut selected = HashSet::new();
        selected.insert(0);
        assert_eq!(
            PrEditBlock::detect(&selected, &[true], &[false], Some(0), None),
            Some(PrEditBlock::Master)
        );

        let mut selected = HashSet::new();
        selected.insert(1);
        assert_eq!(
            PrEditBlock::detect(&selected, &[true, false], &[false, false], Some(0), None),
            Some(PrEditBlock::Hidden)
        );
        assert_eq!(
            PrEditBlock::detect(&selected, &[true, true], &[false, true], Some(0), None),
            Some(PrEditBlock::Locked)
        );
        assert_eq!(
            PrEditBlock::detect(&selected, &[true, true], &[false, false], Some(0), None),
            Some(PrEditBlock::Unsupported)
        );
        assert_eq!(
            PrEditBlock::detect(&selected, &[true, true], &[false, false], Some(0), Some(1)),
            None
        );
    }
}
