//! Note editing operations: add, delete, duplicate, transpose, move, resize.
//!
//! 单音符操作（pencil drag, velocity）在 `note_pencil.rs`。
//!
//! 子模块按主题拆分（每个文件一个主题，测试在 `note_edit/tests/` 同名镜像）：
//! - `add_delete`：增删；
//! - `duplicate`：复制；
//! - `move_resize`：拖动与拉伸；
//! - `transform`：移调 / 翻转 / 变速；
//! - `field_edit`：Info 面板表达式编辑；
//! - `humanize`：人性化随机偏差；
//! - `cleanup`：黑乐谱清理（去重 / 填缝 / 合并）；
//! - `tools`：工具批量生成与切割。

mod add_delete;
mod cleanup;
mod duplicate;
mod edit_targets;
mod field_edit;
mod humanize;
mod move_resize;
mod overlap_remover;
mod quantize_selection;
mod split_parameterized;
mod tools;
mod transform;

pub use duplicate::{RepeatExtentParams, RiffExtentStats, riff_ghost_notes_in_window};

pub use humanize::{
    humanize_preview_note, humanize_preview_note_with_tempo, humanize_preview_notes,
};
pub use move_resize::{note_min_gate, resize_note_bounds, translate_note_tick};
pub use overlap_remover::{
    analyze_overlap_removal_on_model, analyze_overlap_removal_on_model_cancellable,
};
pub use quantize_selection::{
    QuantizeGridContext, QuantizeNotesParams, quantize_note, quantize_note_with_context,
};
pub use split_parameterized::{
    SplitMode, SplitNotesParams, SplitParamError, count_split_result_notes, split_note_pieces,
    split_preview_notes,
};
pub use transform::{
    map_scaled_tick, map_transform_key, map_transform_rect, map_transform_tick,
    scale_selection_note_bounds, scale_selection_rect, scale_selection_tick_pair,
};

#[cfg(test)]
mod tests;

/// 批量编辑的字段（Info 面板选框编辑）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteField {
    /// 力度（0-127）。
    Velocity,
    /// 音符长度 gate（end - start，tick）。
    Gate,
    /// 琴键（0-MAX_KEY）。
    Key,
    /// 起始 tick。
    Tick,
}

/// 翻转方向（选中音符镜像）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlipAxis {
    /// 水平翻转：按选框整体 tick 范围镜像（start/end 互换镜像，gate 不变）。
    Horizontal,
    /// 垂直翻转：按选框整体 key 范围镜像。
    Vertical,
}

/// 随机分布：自然分布（三角，集中靠近 0）/ 均匀分布。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HumanizeDistribution {
    /// 两个独立均匀随机数之差：小偏差常见、大偏差少见，且天然有界。
    #[default]
    Natural,
    /// 区间内等概率。
    Uniform,
}

/// 起始时间偏移单位。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HumanizeTimingUnit {
    /// 毫秒：按音符所在位置的速度换算成 tick。
    #[default]
    Milliseconds,
    /// 直接按 tick。
    Ticks,
}

/// 音符长度偏移单位。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HumanizeGateUnit {
    /// 相对原始长度的百分比。
    #[default]
    Percent,
    /// 直接按 tick。
    Ticks,
}

/// 人性化参数：时间 / 力度 / 时值随机偏差幅度 + 和弦同步度与分布。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HumanizeParams {
    /// 起始时间偏移幅度（单位由 `timing_unit` 决定，0 = 不动）。
    pub timing: u32,
    /// 起始时间偏移单位。
    pub timing_unit: HumanizeTimingUnit,
    /// 力度：velocity ±velocity（clamp 0..=127）。
    pub velocity: u8,
    /// 音符长度偏移幅度（单位由 `gate_unit` 决定，0 = 不动）。
    pub gate: u32,
    /// 音符长度偏移单位。
    pub gate_unit: HumanizeGateUnit,
    /// 和弦同步度 0..=100：同轨同起点音符共享时间/力度随机量的比例。
    pub chord_sync: u8,
    /// 随机分布。
    pub distribution: HumanizeDistribution,
}

impl HumanizeParams {
    /// 旧版三参数（tick）构造：用于仍以 tick 传参的调用方（移动端 FFI）。
    pub fn from_ticks(timing: u32, velocity: u8, gate: u32) -> Self {
        Self {
            timing,
            timing_unit: HumanizeTimingUnit::Ticks,
            velocity,
            gate,
            gate_unit: HumanizeGateUnit::Ticks,
            chord_sync: 0,
            distribution: HumanizeDistribution::Natural,
        }
    }

    /// 三路幅度全为 0：不产生任何修改。
    pub fn is_noop(&self) -> bool {
        self.timing == 0 && self.velocity == 0 && self.gate == 0
    }
}
