use std::collections::{HashMap, HashSet};

use crate::config::ProjectSfConfig;
use crate::document::TrackOverride;
use crate::history::PendingEdits;
use crate::playback::PlaybackState;
use crate::project_data::ProjectData;
use crate::quantize::QuantizePreset;
use crate::region::Region;
use crate::region_draft::RegionDraft;
use yinhe_types::EdgeLink;
use yinhe_types::RegionId;

pub mod sel_rect;
pub mod selection_ops;
pub mod velocity_gate;

pub use sel_rect::{ResizeSide, SelRectState};
use yinhe_types::{RegionGrid, VelocityGradient};

/// 新建 MIRINAE 区域的文档级默认值（只影响后续新建，不改已有对象，不落盘）。
#[derive(Clone, Debug, PartialEq)]
pub struct RegionCreateDefaults {
    /// 固定力度；None = 跟随该轨最近修改力度/100。
    pub velocity: Option<u8>,
    /// 新区域网格；None = 不切格（连续填充）。
    pub grid: Option<RegionGrid>,
    /// 力度渐变默认；Linear 在提交/预览前按几何拟合为水平线性。
    pub velocity_gradient: VelocityGradient,
}

impl Default for RegionCreateDefaults {
    fn default() -> Self {
        Self {
            velocity: None,
            grid: None,
            velocity_gradient: VelocityGradient::Fixed,
        }
    }
}

/// 明确的区域编辑状态（避免多个字段组合出僵死状态）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionEditorState {
    Idle,
    Drawing,
    Editing(RegionId),
}

/// 锚点线（剪刀工具）：两个吸附后的 `(tick, key)` 锚点。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnchorLine {
    pub start: (f64, u8),
    pub end: (f64, u8),
}

/// 通道 AR（MIX 主区域）的选框条目：tick 范围 + 轨道集合。
///
/// 与 `arr_sel_rect` 的区别：通道 AR 以「通道 → 轨道行」组织，一个通道的
/// 轨道索引可能不连续，无法用 `(track_lo, track_hi)` 连续范围表达；因此
/// 选框直接携带轨道集合。框选在「行空间」进行，提交时按行 → 轨道归纳。
#[derive(Clone, Debug, PartialEq)]
pub struct ChanSelRect {
    pub t_start: f64,
    pub t_end: f64,
    /// 选中的轨道索引集合（升序、去重）。
    pub tracks: Vec<u16>,
}

/// 轨道相关派生缓存的聚合容器。
///
/// 全部字段都是权威数据（`ProjectData` / `YinModel`）的派生视图，可安全重建；
/// 不参与 undo 快照，也不落盘。
#[derive(Default)]
pub struct TrackCache {
    /// 每轨显示色（Conductor 用主题主文字色）。
    pub colors: Vec<[f32; 4]>,
    /// 每轨显示信息（名称/音符数/事件数/端口/通道）。
    pub info: Vec<yinhe_core::TrackInfo>,
    /// 源通道 → 该通道首个 program change。
    pub pc_map: HashMap<u8, u8>,
    /// Conductor 轨索引（由模型结构派生）。
    pub conductor_idx: Option<u16>,
}

impl TrackCache {
    /// 从权威数据全量重建 `info` + `colors`（轨道结构变化后调用）。
    /// `conductor_color` 由调用方按当前主题给出。
    pub fn rebuild(&mut self, data: &ProjectData, conductor_color: [f32; 4]) {
        self.rebuild_info(data);
        self.rebuild_colors(data, conductor_color);
    }

    /// 只重建 `info`（改名、增删轨后）。
    pub fn rebuild_info(&mut self, data: &ProjectData) {
        self.info = data.track_info();
    }

    /// 只重建 `colors`（改色、换主题后）。
    pub fn rebuild_colors(&mut self, data: &ProjectData, conductor_color: [f32; 4]) {
        self.colors = data
            .model
            .tracks
            .iter()
            .enumerate()
            .map(|(i, t)| {
                crate::document::track_color_with_conductor_color(
                    t,
                    i,
                    self.conductor_idx,
                    conductor_color,
                )
            })
            .collect();
    }

    /// 只重建 `pc_map`（program change 变化后）。
    pub fn rebuild_pc_map(&mut self, data: &ProjectData) {
        self.pc_map = data.pc_map_cache();
    }

    /// 懒补齐 `colors` 到 `len`（新增轨用调色板兜底，已有元素不动）。
    pub fn ensure_colors_len(&mut self, model: &yinhe_core::YinModel, len: usize) {
        let conductor_idx = self.conductor_idx;
        while self.colors.len() < len {
            let i = self.colors.len();
            self.colors.push(crate::document::track_color(
                &model.tracks[i],
                i,
                conductor_idx,
            ));
        }
    }
}

/// 瞬态编辑状态（不落盘）
/// Selection 参与 undo 快照，其余多为 UI 状态
pub struct EditState {
    pub selected: yinhe_core::Selection,
    pub track_selected: HashSet<u16>,
    pub cursor_tick: Option<f64>,
    pub quantize_arrange: QuantizePreset,
    /// AR 上次非 Off 的网格值（磁吸开关临时关闭时仍显示它）。
    pub quantize_arrange_last: QuantizePreset,
    pub quantize_pianoroll: QuantizePreset,
    /// PR 上次非 Off 的网格值（磁吸开关临时关闭时仍显示它）。
    pub quantize_pianoroll_last: QuantizePreset,
    pub allow_overlapping_notes: bool,
    pub overlap_blocked_behavior: crate::audio_settings::OverlapBlockedBehavior,
    pub playback: PlaybackState,
    pub track_overrides: Vec<TrackOverride>,
    pub track_visible: Vec<bool>,
    pub track_pianoroll_visible: Vec<bool>,
    /// 音轨锁定：锁定的轨道音符不可选择/编辑（仍照常播放）。会话态，不落盘。
    pub track_locked: Vec<bool>,
    pub controller_panels: Vec<yinhe_types::AutomationPanelView>,
    pub show_controller_panels: bool,
    pub soundfont_selected_port: u8,
    pub project_sf: ProjectSfConfig,
    pub pending_edits: PendingEdits,
    /// 轨道派生缓存（颜色/信息/PC 映射/Conductor 索引）。
    pub track_cache: TrackCache,
    pub editing_track: Option<u16>,
    pub sel_rect: SelRectState,
    /// MIRINAE 当前激活区域的工作副本（未提交/拖动预览也在此）。
    pub region: Option<Region>,
    /// 当前激活区域的联动约束工作副本（与永久对象同步，拖动中为预览值）。
    pub region_links: Vec<EdgeLink>,
    /// 当前激活的永久 RegionId；None 表示新草稿/未提交路径。
    pub region_id: Option<RegionId>,
    /// 未闭合区域草稿及其局部撤销/重做历史（每文档独立）。
    pub region_draft: Option<RegionDraft>,
    /// 后续新建 MIRINAE 区域的默认参数（只影响新建，不落盘）。
    pub region_create_defaults: RegionCreateDefaults,
    /// 剪刀工具待确认的锚点线（✓ 切割后清空）。
    pub scissors_line: Option<AnchorLine>,
    pub arr_sel_rect: Vec<(f64, f64, usize, usize)>,
    /// 通道 AR（MIX 主区域）的行空间选框。会话态，不落盘。
    pub chan_ar_sel: Vec<ChanSelRect>,
    pub recent_velocity: Vec<Option<(u32, u8)>>,
    pub recent_gate: Vec<Option<(u32, u32)>>,
    pub arr_am_expanded: Vec<bool>,
    pub arr_am_views:
        HashMap<(u16, yinhe_types::AutomationTarget), yinhe_types::AutomationPanelView>,
    pub arr_am_selected: HashSet<(u16, yinhe_types::AutomationTarget)>,
    pub arr_am_ms: HashMap<(u16, yinhe_types::AutomationTarget), yinhe_types::AmMuteState>,
    /// AR 已选中的音频片段 (轨道索引, 片段 id)。会话态，不落盘。
    pub selected_audio_clips: HashSet<(u16, u32)>,
    /// PR 钢琴卷帘视口（滚动/缩放），每文档独立，不落盘。
    pub pianoroll_view: yinhe_types::PianoRollView,
    /// AR 全局事件行显示状态（AR / 通道 AR 共用）。
    /// 会话态，不落盘，不进 undo。
    pub event_rows_ar: yinhe_types::EventRowsState,
    /// PR 全局事件行显示状态（独立于 AR）。
    pub event_rows_pr: yinhe_types::EventRowsState,
    /// PR 的 CLIP/SONG 模式。true = Clip 模式。
    pub pr_clip_mode: bool,
    /// AR / 通道 AR（MIX 主区域）共用的走带视口（滚动/缩放/行高）。
    /// 每文档独立，不落盘。共用可保证两个视图切换时缩放与位置一致。
    pub arrange_view: yinhe_types::ArrangementView,
    /// 通道 AR：MIDI 通道展开状态（按 global channel 0..=255 索引）。
    /// 展开 = 通道行下方平铺该通道的轨道行与自动化行。
    pub chan_ar_expanded_midi: Vec<bool>,
    /// 通道 AR：音频通道展开状态（按 audio_channel 索引）。
    pub chan_ar_expanded_audio: Vec<bool>,
    /// PR 作曲显示模式：全部 / 高亮 / 音阶。仅影响编辑视图，不落盘、不改工程数据。
    pub scale_view_mode: yinhe_types::ScaleViewMode,
    /// PR 工作调式（主音 + 音阶）。None = 尚未采样；首次渲染时采样当前光标处工程调号。
    pub working_scale: Option<(u8, yinhe_types::ScaleType)>,
    /// 音阶模式下按住临时展开快捷键（瞬态）。
    pub scale_expand_held: bool,
    /// 音阶模式下 ♯ 锁存展开（瞬态，切换基础模式时清零）。
    pub scale_expand_latched: bool,
    /// 临时展开前的视口快照，用于松开且未滚动/缩放时恢复原视口。
    pub scale_expand_restore: Option<ScaleExpandRestore>,
}

/// 临时展开的视口快照：展开前后 key_height 与副轴滚动。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScaleExpandRestore {
    pub before_key_height: f32,
    pub before_cross_scroll: f64,
    pub expanded_key_height: f32,
    pub expanded_cross_scroll: f64,
}

impl Default for EditState {
    fn default() -> Self {
        Self {
            selected: yinhe_core::Selection::default(),
            track_selected: HashSet::new(),
            cursor_tick: Some(0.0),
            quantize_arrange: QuantizePreset::Fraction(1, 4),
            quantize_arrange_last: QuantizePreset::Fraction(1, 4),
            quantize_pianoroll: QuantizePreset::Fraction(1, 16),
            quantize_pianoroll_last: QuantizePreset::Fraction(1, 16),
            allow_overlapping_notes: true,
            overlap_blocked_behavior: crate::audio_settings::OverlapBlockedBehavior::default(),
            playback: PlaybackState::default(),
            track_overrides: vec![TrackOverride::default()],
            track_visible: Vec::new(),
            track_pianoroll_visible: Vec::new(),
            track_locked: Vec::new(),
            controller_panels: vec![yinhe_types::AutomationPanelView::default()],
            show_controller_panels: false,
            soundfont_selected_port: 0,
            project_sf: ProjectSfConfig::default(),
            pending_edits: PendingEdits::default(),
            track_cache: TrackCache::default(),
            editing_track: None,
            sel_rect: SelRectState::default(),
            region: None,
            region_links: Vec::new(),
            region_id: None,
            region_draft: None,
            region_create_defaults: RegionCreateDefaults::default(),
            scissors_line: None,
            arr_sel_rect: Vec::new(),
            chan_ar_sel: Vec::new(),
            recent_velocity: Vec::new(),
            recent_gate: Vec::new(),
            arr_am_expanded: Vec::new(),
            arr_am_views: HashMap::new(),
            arr_am_selected: HashSet::new(),
            arr_am_ms: HashMap::new(),
            selected_audio_clips: HashSet::new(),
            pianoroll_view: yinhe_types::PianoRollView::default(),
            event_rows_ar: yinhe_types::EventRowsState::default(),
            event_rows_pr: yinhe_types::EventRowsState::default(),
            pr_clip_mode: false,
            arrange_view: yinhe_types::ArrangementView::default(),
            chan_ar_expanded_midi: Vec::new(),
            chan_ar_expanded_audio: Vec::new(),
            scale_view_mode: yinhe_types::ScaleViewMode::Chromatic,
            working_scale: None,
            scale_expand_held: false,
            scale_expand_latched: false,
            scale_expand_restore: None,
        }
    }
}

impl EditState {
    /// 当前区域编辑状态。草稿存在即 Drawing；否则按激活永久对象判断。
    pub fn region_editor_state(&self) -> RegionEditorState {
        if self.region_draft.is_some() {
            RegionEditorState::Drawing
        } else if let Some(id) = self.region_id {
            RegionEditorState::Editing(id)
        } else {
            RegionEditorState::Idle
        }
    }

    /// 把草稿几何同步到 UI 工作副本（paint/preview 共用）。
    pub fn sync_region_draft_working_copy(&mut self) {
        if let Some(draft) = self.region_draft.as_ref() {
            self.region = Some(draft.geometry().clone());
            self.region_links = draft.links().to_vec();
            self.region_id = None;
        }
    }

    /// 主音轨 = 选中音轨中索引最小者
    pub fn main_track(&self) -> Option<u16> {
        self.track_selected.iter().min().copied()
    }

    /// PR 画布有效显隐 = `track_pianoroll_visible`。
    ///
    /// 选中某条音轨不再强制把它显示在钢琴卷帘中：隐藏选中轨后 PR 只显示
    /// 其余勾选轨；PR 渲染与滚动条密度预览共用本规则，避免两边漂移。
    pub fn pr_visible(&self) -> Vec<bool> {
        self.track_pianoroll_visible.clone()
    }

    /// 新建区域的生效力度：显式默认优先，否则跟随该轨最近修改/100。
    pub fn effective_region_velocity(&self, track: u16) -> u8 {
        self.region_create_defaults
            .velocity
            .unwrap_or_else(|| self.default_velocity(track))
    }

    /// 写入目标轨 = 主音轨，无选中时回退到首个非 Conductor 轨
    pub fn write_track(&self) -> Option<u16> {
        self.main_track().or_else(|| {
            (0..self.track_visible.len() as u16)
                .find(|&i| Some(i) != self.track_cache.conductor_idx)
        })
    }

    /// 停止（回开头）时把 AR 与 PR 的水平视角重置到工程开头。
    /// PR 用 `main_scroll()` 兼容纵向布局；两处都置 dirty 触发重绘。
    pub fn reset_views_to_start(&mut self) {
        self.arrange_view.base.scroll_x = 0.0;
        self.arrange_view.base.dirty = true;
        *self.pianoroll_view.main_scroll() = 0.0;
        self.pianoroll_view.base.dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_velocity_falls_back_to_100() {
        let state = EditState::default();
        assert_eq!(state.default_velocity(0), 100);
        assert_eq!(state.default_velocity(5), 100);
    }

    #[test]
    fn default_quantize_is_ar_quarter_pr_sixteenth() {
        let state = EditState::default();
        assert_eq!(state.quantize_arrange, QuantizePreset::Fraction(1, 4));
        assert_eq!(state.quantize_pianoroll, QuantizePreset::Fraction(1, 16));
    }

    #[test]
    fn remember_velocity_keeps_latest_tick_per_track() {
        let mut state = EditState::default();
        state.remember_velocity(1, 100, 75);
        assert_eq!(state.default_velocity(1), 75);
        state.remember_velocity(1, 300, 60);
        assert_eq!(state.default_velocity(1), 60);
        state.remember_velocity(1, 50, 90);
        assert_eq!(state.default_velocity(1), 60);
        assert_eq!(state.default_velocity(0), 100);
        state.remember_velocity(2, 0, 10);
        assert_eq!(state.default_velocity(2), 10);
        assert_eq!(state.default_velocity(1), 60);
    }

    #[test]
    fn remember_velocity_same_tick_keeps_latest() {
        let mut state = EditState::default();
        state.remember_velocity(0, 100, 70);
        state.remember_velocity(0, 100, 80);
        assert_eq!(state.default_velocity(0), 80);
    }

    #[test]
    fn default_gate_falls_back_to_interval() {
        let state = EditState::default();
        assert_eq!(state.default_gate(0, 120), 120);
        assert_eq!(state.default_gate(5, 480), 480);
    }

    #[test]
    fn remember_gate_keeps_latest_tick_per_track() {
        let mut state = EditState::default();
        state.remember_gate(1, 100, 75);
        assert_eq!(state.default_gate(1, 120), 75);
        state.remember_gate(1, 300, 60);
        assert_eq!(state.default_gate(1, 120), 60);
        state.remember_gate(1, 50, 90);
        assert_eq!(state.default_gate(1, 120), 60);
        assert_eq!(state.default_gate(0, 120), 120);
        state.remember_gate(2, 0, 10);
        assert_eq!(state.default_gate(2, 120), 10);
        assert_eq!(state.default_gate(1, 120), 60);
    }

    #[test]
    fn remember_gate_same_tick_keeps_latest() {
        let mut state = EditState::default();
        state.remember_gate(0, 100, 70);
        state.remember_gate(0, 100, 80);
        assert_eq!(state.default_gate(0, 120), 80);
    }

    /// 回归：PR/AR 视口随文档走，两个文档的滚动/缩放互不影响。
    #[test]
    fn views_are_independent_per_document() {
        let mut a = crate::document::Document::empty();
        let mut b = crate::document::Document::empty();

        a.edit.pianoroll_view.base.scroll_x = 100.0;
        a.edit.pianoroll_view.base.pixels_per_tick = 0.5;
        b.edit.pianoroll_view.base.scroll_x = 900.0;
        b.edit.pianoroll_view.base.pixels_per_tick = 2.0;

        assert_eq!(a.edit.pianoroll_view.base.scroll_x, 100.0);
        assert_eq!(b.edit.pianoroll_view.base.scroll_x, 900.0);
        assert_eq!(a.edit.pianoroll_view.base.pixels_per_tick, 0.5);
        assert_eq!(b.edit.pianoroll_view.base.pixels_per_tick, 2.0);

        // PR 与 AR 视口互不干扰（同一文档内也是两份独立状态）。
        a.edit.arrange_view.base.scroll_y = 42.0;
        assert_eq!(a.edit.pianoroll_view.base.scroll_y, 0.0);
        assert_eq!(b.edit.arrange_view.base.scroll_y, 0.0);
    }

    /// 停止回开头：AR/PR 水平视角归零，且置 dirty 触发重绘。
    #[test]
    fn reset_views_to_start_zeros_horizontal_scroll() {
        let mut edit = EditState::default();
        edit.arrange_view.base.scroll_x = 1234.0;
        edit.pianoroll_view.base.scroll_x = 5678.0;
        edit.arrange_view.base.dirty = false;
        edit.pianoroll_view.base.dirty = false;

        edit.reset_views_to_start();

        assert_eq!(edit.arrange_view.base.scroll_x, 0.0);
        assert_eq!(edit.pianoroll_view.base.scroll_x, 0.0);
        assert!(edit.arrange_view.base.dirty);
        assert!(edit.pianoroll_view.base.dirty);
    }
    #[test]
    fn pr_visible_does_not_force_selected_track() {
        let state = EditState {
            track_pianoroll_visible: vec![true, false, true],
            track_selected: [1u16].into_iter().collect(),
            ..Default::default()
        };
        assert_eq!(
            state.pr_visible(),
            vec![true, false, true],
            "选中隐藏轨时 PR 显隐必须保持不变"
        );
    }
}
