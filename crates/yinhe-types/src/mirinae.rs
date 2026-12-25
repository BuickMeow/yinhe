//! MIRINAE 永久区域对象。
//!
//! 几何、锚点、轮廓和扫描线填充由 [`Region`] 负责；这里只保存工程身份、
//! 所属轨道、联动约束和生成参数。普通 MIDI 音符结构不增加任何区域字段。

use serde::{Deserialize, Serialize};

use crate::region::Region;
use crate::region_edit::EdgeLink;

/// 独立的区域身份空间（与 Note ID、自动化事件 ID 不共用）。
///
/// 0 保留为“未分配”哨兵，实际 ID 从 1 开始。
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct RegionId(pub u32);

impl RegionId {
    pub const UNASSIGNED: Self = Self(0);

    pub const fn get(self) -> u32 {
        self.0
    }

    pub const fn is_assigned(self) -> bool {
        self.0 != 0
    }
}

/// 当前 MIRINAE 几何离散化与生成规则版本。生成算法改变时递增，
/// 旧工程重开必须按原版本结果生成或明确迁移。
pub const MIRINAE_GENERATOR_VERSION: u16 = 1;

/// 永久 MIRINAE 区域对象。
///
/// 未栅格化时它是工程中的权威数据；播放、导出、渲染按需调用
/// [`Self::note_slots`] 得到展开后的普通音符区间。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MirinaeRegion {
    pub id: RegionId,
    /// 所属轨道下标（与 `YinModel.tracks` 索引同一空间）。
    pub track: u16,
    pub geometry: Region,
    /// 主线/跟随边等临时编辑约束，作为可持久化的生成关联保存。
    #[serde(default)]
    pub links: Vec<EdgeLink>,
    /// 固定起音力度（1..=127）。力度渐变后续通过新字段扩展。
    pub velocity: u8,
    /// 生成规则版本，避免算法升级改变旧工程音符。
    pub generator_version: u16,
}

impl MirinaeRegion {
    pub fn new(id: RegionId, track: u16, geometry: Region, velocity: u8) -> Self {
        Self {
            id,
            track,
            geometry,
            links: Vec::new(),
            velocity: velocity.clamp(1, 127),
            generator_version: MIRINAE_GENERATOR_VERSION,
        }
    }

    pub fn generator_is_current(&self) -> bool {
        self.generator_version == MIRINAE_GENERATOR_VERSION
    }

    /// 整体平移区域几何（联动偏移保持不变）。
    pub fn translate(&mut self, dtick: f64, dkey: f64) {
        self.geometry.translate(dtick, dkey);
    }

    /// 时间轴镜像：几何 tick 取反，联动控制点偏移的 tick 分量同步取反。
    pub fn mirror_time_axis(&mut self, axis: f64) {
        self.geometry.mirror_time_axis(axis);
        for link in &mut self.links {
            for off in &mut link.offsets {
                off.0 = -off.0;
            }
        }
    }

    /// 音高轴镜像：几何 key 取反，联动控制点偏移的 key 分量同步取反。
    pub fn mirror_key_axis(&mut self, axis: f64) {
        self.geometry.mirror_key_axis(axis);
        for link in &mut self.links {
            for off in &mut link.offsets {
                off.1 = -off.1;
            }
        }
    }

    /// 展开当前区域的音符区间 `(key, start_tick, end_tick)`。
    /// 生成版本不是当前版本时拒绝生成，避免用新算法悄悄改变旧工程结果。
    pub fn note_slots(&self, ppq: u32) -> Vec<(u8, u32, u32)> {
        if !self.generator_is_current() {
            return Vec::new();
        }
        self.geometry.note_slots(ppq)
    }

    /// 只展开与指定音高键范围/时间窗口相交的音符区间。
    pub fn note_slots_in_window(
        &self,
        ppq: u32,
        key_lo: u8,
        key_hi: u8,
        tick_lo: u32,
        tick_hi: u32,
    ) -> Vec<(u8, u32, u32)> {
        if !self.generator_is_current() {
            return Vec::new();
        }
        self.geometry
            .note_slots_in_window(ppq, key_lo, key_hi, tick_lo, tick_hi)
    }

    /// 只展开指定音高键范围的音符区间。
    pub fn note_slots_in_key_range(&self, ppq: u32, key_lo: u8, key_hi: u8) -> Vec<(u8, u32, u32)> {
        if !self.generator_is_current() {
            return Vec::new();
        }
        self.geometry.note_slots_in_range(ppq, key_lo, key_hi)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_object_expands_slots_and_keeps_id() {
        let geometry = Region::swept_line((0.0, 62.0), (480.0, 64.0), 120.0);
        let region = MirinaeRegion::new(RegionId(7), 2, geometry, 200);
        assert_eq!(region.id, RegionId(7));
        assert_eq!(region.track, 2);
        assert_eq!(region.velocity, 127);
        assert!(region.generator_is_current());
        assert_eq!(region.note_slots(480).len(), 3);
    }

    #[test]
    fn unsupported_generator_version_refuses_to_generate() {
        let geometry = Region::swept_line((0.0, 62.0), (480.0, 64.0), 120.0);
        let mut region = MirinaeRegion::new(RegionId(8), 0, geometry, 100);
        assert_eq!(region.note_slots(480).len(), 3);
        region.generator_version = MIRINAE_GENERATOR_VERSION.wrapping_add(1);
        assert!(!region.generator_is_current());
        assert!(region.note_slots(480).is_empty());
        assert!(region.note_slots_in_key_range(480, 62, 64).is_empty());
    }

    #[test]
    fn region_id_zero_is_unassigned() {
        assert!(!RegionId::UNASSIGNED.is_assigned());
        assert!(RegionId(1).is_assigned());
    }
}
