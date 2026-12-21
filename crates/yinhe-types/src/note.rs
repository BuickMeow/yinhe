use serde::{Deserialize, Serialize};

/// A time signature event at a specific tick position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimeSigEvent {
    pub tick: u32,
    pub numerator: u8,
    /// Denominator as power of 2: 2 means 4 (2^2).
    pub denominator: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[repr(C)]
pub struct Note {
    /// 全局唯一身份（由 YinModel 发号器分配，0 = 未分配）。
    /// 跨 track 移动/缩放保持不变；新建/粘贴/复制由发号器发新 id。
    pub id: u32,
    pub start_tick: u32,
    pub end_tick: u32,
    pub velocity: u8,
    pub track: u16,
}

const _: () = assert!(std::mem::size_of::<Note>() == 16);

/// automation 面板 velocity 笔划输出：修改单个音符的 velocity。
/// 按 (track, start_tick, key) 寻址，与 `Document::set_notes_velocity` 对应。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VelocityEdit {
    pub track: u16,
    pub start_tick: u32,
    pub key: u8,
    pub velocity: u8,
}

/// Pencil-tool drag output for modifying existing notes.
#[derive(Clone, Debug)]
pub enum PencilNoteDrag {
    /// Moving a single note by (delta_ticks, delta_keys) from its original position.
    Move {
        /// 精确目标身份（0 = 旧式按三元组定位）。
        id: u32,
        track: u16,
        start_tick: u32,
        key: u8,
        delta_ticks: i64,
        delta_keys: i32,
    },
    /// Resizing the right edge of a note.
    ResizeRight {
        /// 精确目标身份（0 = 旧式按三元组定位）。
        id: u32,
        track: u16,
        start_tick: u32,
        key: u8,
        new_end_tick: u32,
    },
    /// Resizing the left edge of a note.
    ResizeLeft {
        /// 精确目标身份（0 = 旧式按三元组定位）。
        id: u32,
        track: u16,
        start_tick: u32,
        key: u8,
        new_start_tick: u32,
    },
}
