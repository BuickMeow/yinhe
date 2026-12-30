//! 侧栏/设备链共享状态：选项卡焦点、信息面板展示内容与设备链通道语境。

use yinhe_types::AutomationTarget;

/// dock 的通道语境 = 混音通道身份。
///
/// MIDI 通道同时是乐器（内置音源或插件）的挂载点；音频通道、每轨 LC、
/// Master 各自独立。`DockContext` 与 `InsertTarget` 都是 `ChannelId`，
/// 右栏、设备链与混音条共用同一身份。
pub(crate) type DockContext = yinhe_types::ChannelId;

/// 兼容旧接口：哪一类内容需要展示（用于右键/快捷键定位到对应选项卡）。
/// 新的多栏布局里，它映射到 `PanelKind` 并 focus 对应标签。
#[derive(PartialEq, Clone, Copy)]
pub enum RightTab {
    Info,
}

/// 信息面板中展示的内容类型（多合一设计）。
#[derive(Clone, Debug)]
pub enum InfoContent {
    /// 选中的自动化锚点，通过 event_idx 在 lane.events 中的索引定位。
    /// value/tick/shape 从模型实时读取，锚点移动/undo 后索引仍能跟踪。
    Anchor {
        track_idx: u16,
        lane_idx: usize,
        event_idx: usize,
        target: AutomationTarget,
        /// Some = lane 属于 MixerNode.automation（LC / Master）。
        node: Option<yinhe_types::ChannelId>,
    },
    /// 选中的音轨（由 doc.edit.track_selected 决定哪些音轨）
    Track,
    /// 选中的混音通道（MIX 通道 AR / 通道条点击）。
    Channel(yinhe_types::ChannelId),
}
