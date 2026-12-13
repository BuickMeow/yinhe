//! 混音台 UI 状态与每文档机架。
//!
//! `mixer_racks` / `instrument_racks` 与 `workspace.documents` 必须同长度、
//! 同下标（新建/打开/关闭文档时同步 push/remove）。归到一处后，这条不变式
//! 只需要在这里和文档生命周期两处维护。
//!
//! `workspace` 本身仍是 App 的核心域：它承载文档、选区、历史与保存版本，
//! 调用点遍布所有模块。只搬字段不改方法会让所有调用点变长，因此保留在
//! App，等文档相关方法整体迁出时再一起处理。

#[derive(Default)]
pub(crate) struct MixHost {
    pub ui: crate::mix::MixUiState,
    /// 每文档 insert 机架（与 workspace.documents 平行）。
    pub mixer_racks: Vec<crate::mix::MixerRack>,
    /// 每文档乐器机架（与 workspace.documents 平行）。
    pub instrument_racks: Vec<crate::mix::InstrumentRack>,
}
