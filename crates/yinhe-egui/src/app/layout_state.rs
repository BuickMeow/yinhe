//! 布局状态：面板显隐、尺寸、右栏、浮动窗口矩形。
//!
//! 从 `App` 归拢而来。这些字段可持久化到 `LayoutSettings`（app.rs 构造时
//! 读入、帧末写回），运行期只由布局/窗口代码读写，不参与音乐数据。
//! 归组后 `App` 不再逐个持有 20 多个尺寸与开关。

use crate::app::view_state::FloatRects;

pub(crate) struct LayoutHost {
    pub transport_panel_width: f32,
    /// AR 左右分栏宽度（px）。
    pub arr_split: f32,

    // ── 右栏 ──
    pub right_panel_width: f32,
    pub right_tab: Option<crate::panel_state::RightTab>,
    /// 右栏多栏选项卡布局（跨会话持久化到 LayoutSettings）。
    pub right_panel_layout: yinhe_editor_core::right_panel_layout::RightPanelLayout,
    // ── 左栏 ──
    pub left_panel_width: f32,
    pub left_panel_open: bool,
    /// 左栏多栏选项卡布局（默认图层/事件/历史）。
    pub left_panel_layout: yinhe_editor_core::right_panel_layout::RightPanelLayout,
    pub info_content: Option<crate::panel_state::InfoContent>,
    /// 未固定侧栏页面的临时查看位置（运行期，不写布局；固定后才持久化）。
    pub sidebar_temp: Option<(
        crate::right_panel::dock::DockSide,
        yinhe_editor_core::right_panel_layout::PanelKind,
    )>,
    /// 首页字段结果在侧栏中的待滚动目标（运行期，消费一次）。
    pub sidebar_field_focus: Option<(
        crate::right_panel::dock::DockSide,
        crate::panel_catalog::FieldId,
    )>,

    // ── 底部设备栏 / 混音台 / 主输出表 ──
    /// 工程走带视图是否显示（至少一个视图必须开着）。
    pub show_arrange: bool,
    pub show_pianoroll_in_arrange: bool,
    pub show_bottom_dock: bool,
    pub bottom_dock_height: f32,
    pub show_mixer_panel: bool,
    pub mix_height: f32,
    /// 混音台高度自动随通道数扩展；用户拖拽分割条后转为手动。
    pub mix_height_auto: bool,
    pub show_meter_panel: bool,
    pub meter_height: f32,
    /// 主输出表运行时状态（模块顺序来自 LayoutSettings）。
    pub meter_panel: crate::chrome::meter_panel::MeterPanelState,

    // ── 浮动窗口（泊出为独立 OS 窗口）──
    /// 与对应 `show_*` 停靠开关互斥（泊出时 `show_*` 置 false）。
    pub float_pianoroll: bool,
    pub float_bottom_dock: bool,
    pub float_mixer: bool,
    pub float_meter: bool,
    /// 工程走带主视图浮动（ARRANGE）。
    pub float_arrange: bool,
    /// 浮动窗口最近稳定矩形（停稳一帧后写入，持久化到 LayoutSettings）。
    pub float_rects: FloatRects,

    /// 桌面编辑 HUD 运行期状态（位置拖动、字段手势、专项任务等）。
    pub edit_hud: crate::edit_hud::EditHudHost,
}
