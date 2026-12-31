//! MIDI 系统专属消息（SysEx）工程存储结构。

use serde::{Deserialize, Serialize};

/// 一条原始 SysEx 事件（稀疏设备/音色控制消息，不进音符桶）。
///
/// `data` 原样保存 SMF `F0`/`F7` + varlen 长度之后的字节（通常包含末尾 `F7`，
/// 原文件含与不含均按原字节保留），导出时按 `status` 原样写回，保证未知 SysEx
/// 与 F7 续包逐字节无损往返。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysexEvent {
    /// 绝对 tick。
    pub tick: u32,
    /// 归属轨道索引（对应 `YinModel.tracks` 下标；与自动化 lane 的 track 口径一致）。
    pub track: u16,
    /// SMF 状态字节：`0xF0`（SysEx 起始）或 `0xF7`（续包 / Escape）。
    pub status: u8,
    /// 原始载荷字节。
    pub data: Vec<u8>,
    /// 会话内显式事件身份（同 tick 同内容重复事件也各有不同 id）。
    ///
    /// 不持久化到 `.yin`（`serde(skip)` 保持第 8 段 wire format 与旧读写器兼容），
    /// 加载后由 [`crate::YinModel::ensure_sysex_ids`] 分配。
    #[serde(skip)]
    pub id: u32,
}
