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

/// 非破坏性网格对齐方式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegionGridAlign {
    /// 对齐全局固定 tick 网格（`k * step_ticks`）。
    #[default]
    Grid,
    /// 每行扫描区间从各自起点开始按 `step_ticks` 切分。
    RowStart,
}

/// 区域生成音符时施加的非破坏性网格切割参数。
///
/// 网格只影响生成结果，不修改轮廓几何；调整或关闭网格可随时恢复。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RegionGrid {
    /// 每格长度（tick），必须 >= 1。
    pub step_ticks: u32,
    #[serde(default)]
    pub align: RegionGridAlign,
    /// 占空比（0..=1）：每格实际发声长度占格宽比例；1 表示整格对齐切分。
    pub gate: f32,
}

impl RegionGrid {
    pub fn new(step_ticks: u32, align: RegionGridAlign, gate: f32) -> Self {
        Self {
            step_ticks: step_ticks.max(1),
            align,
            gate: if gate.is_finite() {
                gate.clamp(0.05, 1.0)
            } else {
                1.0
            },
        }
    }

    fn duty(self) -> f64 {
        if self.gate.is_finite() {
            f64::from(self.gate.clamp(0.05, 1.0))
        } else {
            1.0
        }
    }
}

/// 区域力度渐变：生成音符时按采样点计算起音力度（不改写几何）。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum VelocityGradient {
    /// 固定力度（使用 `MirinaeRegion::velocity`）。
    #[default]
    Fixed,
    /// 二维空间线性渐变：从 (start_tick, start_key) 到 (end_tick, end_key)
    /// 投影采样，坐标随区域几何一起移动/翻转。
    Linear {
        start_velocity: u8,
        end_velocity: u8,
        start_tick: f64,
        start_key: f64,
        end_tick: f64,
        end_key: f64,
    },
    /// 行内相对渐变：每个扫描区间从左边界到右边界采样。
    Row {
        start_velocity: u8,
        end_velocity: u8,
    },
}

impl VelocityGradient {
    /// 按区域几何外接范围规范化渐变坐标：
    /// - `Linear` 固定为水平线性（左右跨度为区域最小/最大 tick，垂直居中）；
    /// - `Row` / `Fixed` 原样返回。
    ///
    /// 新建默认值/草稿没有稳定几何时用此规则在提交前收敛到同一空间渐变，
    /// 永久区域的渐变坐标已保存，不经过这里改写。
    pub fn fitted_to_geometry(&self, geometry: &Region) -> Self {
        match self {
            Self::Linear {
                start_velocity,
                end_velocity,
                ..
            } => {
                let Some((min_t, max_t, min_k, max_k)) = geometry.rough_bounds() else {
                    return self.clone();
                };
                let mid_key = (min_k + max_k) * 0.5;
                Self::Linear {
                    start_velocity: (*start_velocity).clamp(1, 127),
                    end_velocity: (*end_velocity).clamp(1, 127),
                    start_tick: min_t,
                    start_key: mid_key,
                    end_tick: max_t,
                    end_key: mid_key,
                }
            }
            Self::Row {
                start_velocity,
                end_velocity,
            } => Self::Row {
                start_velocity: (*start_velocity).clamp(1, 127),
                end_velocity: (*end_velocity).clamp(1, 127),
            },
            Self::Fixed => Self::Fixed,
        }
    }
}

/// 区域生成出的音符槽位（含按渐变计算的起音力度）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionNote {
    pub key: u8,
    pub start_tick: u32,
    pub end_tick: u32,
    pub velocity: u8,
}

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
    /// 可选的非破坏性网格切割参数；None = 保持原扫描区间。
    #[serde(default)]
    pub grid: Option<RegionGrid>,
    /// 力度渐变；默认固定力度，旧工程与旧剪贴板数据自动回退。
    #[serde(default)]
    pub velocity_gradient: VelocityGradient,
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
            grid: None,
            velocity_gradient: VelocityGradient::Fixed,
        }
    }

    pub fn generator_is_current(&self) -> bool {
        self.generator_version == MIRINAE_GENERATOR_VERSION
    }

    /// 整体平移区域几何与线性渐变坐标（联动偏移保持不变）。
    pub fn translate(&mut self, dtick: f64, dkey: f64) {
        self.geometry.translate(dtick, dkey);
        if let VelocityGradient::Linear {
            start_tick,
            end_tick,
            start_key,
            end_key,
            ..
        } = &mut self.velocity_gradient
        {
            *start_tick += dtick;
            *end_tick += dtick;
            *start_key += dkey;
            *end_key += dkey;
        }
    }

    /// 时间轴镜像：几何/联动/渐变坐标同步镜像；行内渐变方向随镜像反转。
    pub fn mirror_time_axis(&mut self, axis: f64) {
        self.geometry.mirror_time_axis(axis);
        for link in &mut self.links {
            for off in &mut link.offsets {
                off.0 = -off.0;
            }
        }
        match &mut self.velocity_gradient {
            VelocityGradient::Linear {
                start_velocity,
                end_velocity,
                start_tick,
                end_tick,
                ..
            } => {
                let ns = axis - *end_tick;
                let ne = axis - *start_tick;
                std::mem::swap(start_velocity, end_velocity);
                *start_tick = ns;
                *end_tick = ne;
            }
            VelocityGradient::Row {
                start_velocity,
                end_velocity,
            } => {
                std::mem::swap(start_velocity, end_velocity);
            }
            VelocityGradient::Fixed => {}
        }
    }

    /// 音高轴镜像：几何/联动/渐变坐标同步镜像。
    pub fn mirror_key_axis(&mut self, axis: f64) {
        self.geometry.mirror_key_axis(axis);
        for link in &mut self.links {
            for off in &mut link.offsets {
                off.1 = -off.1;
            }
        }
        if let VelocityGradient::Linear {
            start_velocity,
            end_velocity,
            start_key,
            end_key,
            ..
        } = &mut self.velocity_gradient
        {
            let nk = axis - *end_key;
            let ek = axis - *start_key;
            std::mem::swap(start_velocity, end_velocity);
            *start_key = nk;
            *end_key = ek;
        }
    }

    /// 采样某颗生成音符的起音力度。
    ///
    /// MIDI 每颗音符只有一个起音力度，因此渐变在音符起点采样，不自动切碎长音。
    pub fn velocity_at_note(&self, start_tick: f64, key: f64, row_start: f64, row_end: f64) -> u8 {
        let interpolate = |a: u8, b: u8, t: f64| -> u8 {
            let t = t.clamp(0.0, 1.0);
            let lo = f64::from(a.clamp(1, 127));
            let hi = f64::from(b.clamp(1, 127));
            (lo + (hi - lo) * t).round().clamp(1.0, 127.0) as u8
        };
        match &self.velocity_gradient {
            VelocityGradient::Fixed => self.velocity.clamp(1, 127),
            VelocityGradient::Linear {
                start_velocity,
                end_velocity,
                start_tick: st,
                start_key: sk,
                end_tick: et,
                end_key: ek,
            } => {
                let dx = *et - *st;
                let dy = *ek - *sk;
                let len2 = dx * dx + dy * dy;
                if !len2.is_finite() || len2 <= 1e-12 {
                    return (*start_velocity).clamp(1, 127);
                }
                let t = ((start_tick - *st) * dx + (key - *sk) * dy) / len2;
                interpolate(*start_velocity, *end_velocity, t)
            }
            VelocityGradient::Row {
                start_velocity,
                end_velocity,
            } => {
                let span = row_end - row_start;
                let t = if span > 1e-9 {
                    (start_tick - row_start) / span
                } else {
                    0.0
                };
                interpolate(*start_velocity, *end_velocity, t)
            }
        }
    }

    fn base_slots_in_range(&self, ppq: u32, key_lo: u8, key_hi: u8) -> Vec<(u8, u32, u32)> {
        self.geometry.note_slots_in_range(ppq, key_lo, key_hi)
    }

    /// 该区域的几何包围盒是否可能覆盖请求音高键（O(轮廓锚点)，不扫线不生成音符）。
    pub fn may_touch_key(&self, key: u8) -> bool {
        self.may_touch_key_range(key, key)
    }

    /// 该区域的几何包围盒是否与 `[key_lo, key_hi]` 有交集。
    pub fn may_touch_key_range(&self, key_lo: u8, key_hi: u8) -> bool {
        if key_lo > key_hi {
            return false;
        }
        let Some((_, _, min_k, max_k)) = self.geometry.rough_bounds() else {
            return false;
        };
        if !min_k.is_finite() || !max_k.is_finite() {
            return true;
        }
        max_k.ceil() >= f64::from(key_lo) && min_k.floor() <= f64::from(key_hi)
    }

    /// 应用非破坏性网格后展开槽位 `(key, start, end)`（不含力度）。
    fn expanded_slots_in_range(&self, ppq: u32, key_lo: u8, key_hi: u8) -> Vec<(u8, u32, u32)> {
        let base = self.base_slots_in_range(ppq, key_lo, key_hi);
        let Some(grid) = self.grid else {
            return base;
        };
        if grid.step_ticks == 0 {
            return base;
        }
        let step = u64::from(grid.step_ticks);
        let duty = grid.duty();
        let mut out = Vec::new();
        for (key, start, end) in base {
            if start >= end {
                continue;
            }
            let e = u64::from(end);
            match grid.align {
                RegionGridAlign::Grid => {
                    let s = u64::from(start);
                    let mut cell = (s / step) * step;
                    while cell < e {
                        let next = cell.saturating_add(step);
                        let lo = cell.max(s);
                        let hi = next.min(e);
                        push_duty_note(&mut out, key, lo, hi, duty);
                        if next <= cell {
                            break;
                        }
                        cell = next;
                    }
                }
                RegionGridAlign::RowStart => {
                    let mut pos = u64::from(start);
                    while pos < e {
                        let next = pos.saturating_add(step).min(e);
                        push_duty_note(&mut out, key, pos, next, duty);
                        if next <= pos {
                            break;
                        }
                        pos = next;
                    }
                }
            }
        }
        out
    }

    /// 生成循环的统一实现：`window = Some((lo, hi))` 时只产出终点不早于
    /// `lo`、起点早于 `hi` 的音符，且网格枚举只遍历与窗口相交的格。
    fn for_each_generated(
        &self,
        ppq: u32,
        key_lo: u8,
        key_hi: u8,
        window: Option<(u64, u64)>,
        emit: &mut impl FnMut(RegionNote),
    ) {
        if !self.generator_is_current() || key_lo > key_hi {
            return;
        }
        let base = self.base_slots_in_range(ppq, key_lo, key_hi);
        if let Some(grid) = self.grid.filter(|g| g.step_ticks > 0) {
            let step = u64::from(grid.step_ticks);
            let duty = grid.duty();
            for (key, start, end) in base {
                let e = u64::from(end);
                let s = u64::from(start);
                if s >= e {
                    continue;
                }
                if let Some((wlo, whi)) = window
                    && (e <= wlo || s >= whi)
                {
                    continue;
                }
                let mut push = |lo: u64, hi: u64| {
                    if let Some((ns, ne)) = duty_bounds(lo, hi, duty)
                        && window
                            .is_none_or(|(wlo, whi)| u64::from(ne) > wlo && u64::from(ns) < whi)
                    {
                        let velocity = self.velocity_at_note(
                            f64::from(ns),
                            f64::from(key),
                            f64::from(start),
                            f64::from(end),
                        );
                        emit(RegionNote {
                            key,
                            start_tick: ns,
                            end_tick: ne,
                            velocity,
                        });
                    }
                };
                match grid.align {
                    RegionGridAlign::Grid => {
                        let first = s / step;
                        let last = (e - 1) / step;
                        let (k_min, k_max) = match window {
                            Some((wlo, whi)) => {
                                if whi == 0 {
                                    continue;
                                }
                                (wlo / step, (whi - 1) / step)
                            }
                            None => (0, u64::MAX),
                        };
                        let begin = first.max(k_min);
                        let finish = last.min(k_max);
                        if begin > finish {
                            continue;
                        }
                        let mut k = begin;
                        while k <= finish {
                            let cell = k.saturating_mul(step);
                            let next = cell.saturating_add(step);
                            push(cell.max(s), next.min(e));
                            if k == u64::MAX {
                                break;
                            }
                            k += 1;
                        }
                    }
                    RegionGridAlign::RowStart => {
                        let cell_count = (e - s).div_ceil(step);
                        let last = cell_count.saturating_sub(1);
                        let (n_min, n_max) = match window {
                            Some((wlo, whi)) => {
                                if whi <= s {
                                    continue;
                                }
                                let n_min = if wlo >= s { (wlo - s) / step } else { 0 };
                                (n_min, (whi - 1 - s) / step)
                            }
                            None => (0, u64::MAX),
                        };
                        let finish = last.min(n_max);
                        if n_min > finish {
                            continue;
                        }
                        let mut n = n_min;
                        while n <= finish {
                            let pos = s.saturating_add(n.saturating_mul(step));
                            let next = pos.saturating_add(step).min(e);
                            push(pos, next);
                            if n == u64::MAX {
                                break;
                            }
                            n += 1;
                        }
                    }
                }
            }
            return;
        }
        for (key, start, end) in base {
            let s = u64::from(start);
            let e = u64::from(end);
            if let Some((wlo, whi)) = window
                && (e <= wlo || s >= whi)
            {
                continue;
            }
            let velocity = self.velocity_at_note(
                f64::from(start),
                f64::from(key),
                f64::from(start),
                f64::from(end),
            );
            emit(RegionNote {
                key,
                start_tick: start,
                end_tick: end,
                velocity,
            });
        }
    }

    /// 按当前网格与力度渐变生成音符槽位。
    pub fn generated_notes_in_range(&self, ppq: u32, key_lo: u8, key_hi: u8) -> Vec<RegionNote> {
        let mut out = Vec::new();
        self.for_each_generated(ppq, key_lo, key_hi, None, &mut |n| out.push(n));
        out
    }

    /// 全区域生成结果（含网格与力度渐变）。
    pub fn generated_notes(&self, ppq: u32) -> Vec<RegionNote> {
        self.generated_notes_in_range(ppq, 0, crate::MAX_KEY)
    }

    /// 只生成与指定音高键范围/时间窗口相交的音符（增量/视口按需生成）。
    ///
    /// 窗口不仅过滤结果：网格枚举直接跳到与窗口相交的格，高密度网格下
    /// 生成成本只取决于窗口内的音符数，而不是整个区域的总音符数。
    pub fn generated_notes_in_window(
        &self,
        ppq: u32,
        key_lo: u8,
        key_hi: u8,
        tick_lo: u32,
        tick_hi: u32,
    ) -> Vec<RegionNote> {
        if !self.generator_is_current() || key_lo > key_hi || tick_lo >= tick_hi {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.for_each_generated(
            ppq,
            key_lo,
            key_hi,
            Some((u64::from(tick_lo), u64::from(tick_hi))),
            &mut |n| out.push(n),
        );
        out
    }

    /// 不物化音符地统计生成结果：`(总数, 最大 end_tick, 含音符的 key 列表)`。
    pub fn generated_stats(&self, ppq: u32) -> (u64, u32, Vec<u8>) {
        if !self.generator_is_current() {
            return (0, 0, Vec::new());
        }
        let base = self.base_slots_in_range(ppq, 0, crate::MAX_KEY);
        let grid = self.grid.filter(|g| g.step_ticks > 0);
        let mut count = 0u64;
        let mut max_end = 0u32;
        let mut keys = Vec::new();
        for (key, start, end) in base {
            if start >= end {
                continue;
            }
            let s = u64::from(start);
            let e = u64::from(end);
            let Some(grid) = grid else {
                count = count.saturating_add(1);
                max_end = max_end.max(end);
                keys.push(key);
                continue;
            };
            let step = u64::from(grid.step_ticks);
            let duty = grid.duty();
            let (first_cell, last_cell) = match grid.align {
                RegionGridAlign::Grid => (s / step, (e - 1) / step),
                RegionGridAlign::RowStart => (0, (e - s).div_ceil(step).saturating_sub(1)),
            };
            if first_cell > last_cell {
                continue;
            }
            count = count.saturating_add(last_cell - first_cell + 1);
            // 最后一个格的终点决定该行的最大 end_tick。
            let (lo, hi) = match grid.align {
                RegionGridAlign::Grid => {
                    let cell = last_cell.saturating_mul(step);
                    (cell.max(s), cell.saturating_add(step).min(e))
                }
                RegionGridAlign::RowStart => {
                    let pos = s.saturating_add(last_cell.saturating_mul(step));
                    (pos, pos.saturating_add(step).min(e))
                }
            };
            if let Some((_, last_end)) = duty_bounds(lo, hi, duty) {
                max_end = max_end.max(last_end);
            }
            keys.push(key);
        }
        keys.sort_unstable();
        keys.dedup();
        (count, max_end, keys)
    }

    /// 不物化音符地统计某 key 的生成总数。
    pub fn generated_note_count(&self, ppq: u32, key: u8) -> u64 {
        self.generated_note_count_before(ppq, key, None)
    }

    /// 某 key 中 start_tick < `tick` 的生成音符数量（`tick = None` = 全部）。
    pub fn generated_note_count_before(&self, ppq: u32, key: u8, tick: Option<u32>) -> u64 {
        if !self.generator_is_current() {
            return 0;
        }
        let before = tick.map(u64::from);
        let base = self.base_slots_in_range(ppq, key, key);
        let grid = self.grid.filter(|g| g.step_ticks > 0);
        let mut count = 0u64;
        for (_, start, end) in base {
            if start >= end {
                continue;
            }
            let s = u64::from(start);
            let e = u64::from(end);
            let Some(grid) = grid else {
                if before.is_none_or(|b| s < b) {
                    count = count.saturating_add(1);
                }
                continue;
            };
            let step = u64::from(grid.step_ticks);
            let (cell_first, cell_last) = match grid.align {
                RegionGridAlign::Grid => (s / step, (e - 1) / step),
                RegionGridAlign::RowStart => (0, (e - s).div_ceil(step).saturating_sub(1)),
            };
            let last = match before {
                None => cell_last,
                Some(b) => {
                    if b <= s {
                        continue;
                    }
                    let limit = match grid.align {
                        RegionGridAlign::Grid => (b - 1) / step,
                        RegionGridAlign::RowStart => (b - 1 - s) / step,
                    };
                    cell_last.min(limit)
                }
            };
            if cell_first <= last {
                count = count.saturating_add(last - cell_first + 1);
            }
        }
        count
    }

    /// 展开当前区域的音符区间 `(key, start_tick, end_tick)`（含网格切割）。
    /// 生成版本不是当前版本时拒绝生成，避免用新算法悄悄改变旧工程结果。
    pub fn note_slots(&self, ppq: u32) -> Vec<(u8, u32, u32)> {
        if !self.generator_is_current() {
            return Vec::new();
        }
        self.expanded_slots_in_range(ppq, 0, crate::MAX_KEY)
    }

    /// 只展开与指定音高键范围/时间窗口相交的音符区间（含网格切割）。
    pub fn note_slots_in_window(
        &self,
        ppq: u32,
        key_lo: u8,
        key_hi: u8,
        tick_lo: u32,
        tick_hi: u32,
    ) -> Vec<(u8, u32, u32)> {
        self.expanded_slots_in_range(ppq, key_lo, key_hi)
            .into_iter()
            .filter(|&(_, s, e)| e > tick_lo && s < tick_hi)
            .collect()
    }

    /// 只展开指定音高键范围的音符区间（含网格切割）。
    pub fn note_slots_in_key_range(&self, ppq: u32, key_lo: u8, key_hi: u8) -> Vec<(u8, u32, u32)> {
        if !self.generator_is_current() {
            return Vec::new();
        }
        self.expanded_slots_in_range(ppq, key_lo, key_hi)
    }
}

fn duty_bounds(lo: u64, hi: u64, duty: f64) -> Option<(u32, u32)> {
    if hi <= lo {
        return None;
    }
    let span = hi - lo;
    let len = ((span as f64) * duty).round().max(1.0) as u64;
    let len = len.min(span);
    let end = lo.saturating_add(len).min(u64::from(u32::MAX)).max(lo + 1);
    if lo > u64::from(u32::MAX) || end <= lo {
        return None;
    }
    Some((lo as u32, end as u32))
}

fn push_duty_note(out: &mut Vec<(u8, u32, u32)>, key: u8, lo: u64, hi: u64, duty: f64) {
    if let Some((s, e)) = duty_bounds(lo, hi, duty) {
        out.push((key, s, e));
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

    fn rect_region(start_tick: f64, end_tick: f64) -> Region {
        Region {
            contours: vec![crate::region::Contour {
                anchors: vec![
                    crate::region::Anchor::new(start_tick, 60.0),
                    crate::region::Anchor::new(end_tick, 60.0),
                    crate::region::Anchor::new(end_tick, 60.0),
                    crate::region::Anchor::new(start_tick, 60.0),
                ],
                closed: true,
            }],
        }
    }

    #[test]
    fn non_destructive_grid_aligns_to_global_or_row_start_with_duty() {
        let mut region = MirinaeRegion::new(RegionId(1), 0, rect_region(15.0, 100.0), 100);
        region.grid = Some(RegionGrid::new(30, RegionGridAlign::Grid, 1.0));
        let grid_slots: Vec<_> = region
            .note_slots(480)
            .into_iter()
            .map(|(_, s, e)| (s, e))
            .collect();
        assert_eq!(
            grid_slots,
            vec![(15, 30), (30, 60), (60, 90), (90, 100)],
            "全局网格按 30 tick 边界切分"
        );

        region.grid = Some(RegionGrid::new(30, RegionGridAlign::RowStart, 0.5));
        let row_slots: Vec<_> = region.note_slots(480);
        // 行起点 15：格 [15,45]→[15,30]（50%），[45,75]→[45,60]，
        // [75,100]→[75,88]（25 tick 打折 12.5 四舍五入 13 → 88）。
        assert_eq!(row_slots, vec![(60, 15, 30), (60, 45, 60), (60, 75, 88)]);

        // 非破坏性：关掉网格立即恢复单一长音。
        region.grid = None;
        assert_eq!(region.note_slots(480), vec![(60, 15, 100)]);
    }

    #[test]
    fn velocity_gradient_samples_linear_and_row_spatially() {
        let mut region = MirinaeRegion::new(RegionId(1), 0, rect_region(0.0, 100.0), 50);
        region.velocity_gradient = VelocityGradient::Linear {
            start_velocity: 32,
            end_velocity: 127,
            start_tick: 0.0,
            start_key: 60.0,
            end_tick: 100.0,
            end_key: 60.0,
        };
        let fixed = region.generated_notes(480);
        assert_eq!(fixed.len(), 1);
        assert_eq!(fixed[0].velocity, 32, "普通空间渐变在音符起点采样");

        region.grid = Some(RegionGrid::new(50, RegionGridAlign::RowStart, 1.0));
        let notes = region.generated_notes(480);
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].start_tick, 0);
        assert_eq!(notes[0].velocity, 32);
        assert_eq!(notes[1].start_tick, 50);
        assert_eq!(
            notes[1].velocity, 80,
            "tick 50 位于渐变中点附近 (32+127)/2≈80"
        );

        region.velocity_gradient = VelocityGradient::Row {
            start_velocity: 32,
            end_velocity: 127,
        };
        region.grid = Some(RegionGrid::new(25, RegionGridAlign::RowStart, 1.0));
        let row_notes = region.generated_notes(480);
        assert_eq!(row_notes.len(), 4);
        let velocities: Vec<u8> = row_notes.iter().map(|n| n.velocity).collect();
        assert!(velocities.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(velocities[0], 32);
        assert!(velocities[3] > velocities[1]);
    }

    #[test]
    fn window_generation_matches_full_filter_and_transform_keeps_gradient_attached() {
        let mut region = MirinaeRegion::new(RegionId(1), 0, rect_region(0.0, 120.0), 100);
        region.grid = Some(RegionGrid::new(30, RegionGridAlign::Grid, 0.5));
        region.velocity_gradient = VelocityGradient::Linear {
            start_velocity: 40,
            end_velocity: 120,
            start_tick: 0.0,
            start_key: 60.0,
            end_tick: 120.0,
            end_key: 60.0,
        };
        let full = region.generated_notes(480);
        let window = region.generated_notes_in_window(480, 60, 60, 30, 75);
        let want: Vec<_> = full
            .iter()
            .copied()
            .filter(|n| n.end_tick > 30 && n.start_tick < 75)
            .collect();
        assert_eq!(window, want);
        // 平移区域后渐变坐标跟随，音符相对位置力度不变（行起点网格随区域平移）。
        region.grid = Some(RegionGrid::new(30, RegionGridAlign::RowStart, 0.5));
        let before = region.generated_notes(480);
        region.translate(200.0, 0.0);
        let moved = region.generated_notes(480);
        assert_eq!(moved.len(), before.len());
        for (a, b) in before.iter().zip(&moved) {
            assert_eq!(a.velocity, b.velocity);
            assert_eq!(b.start_tick, a.start_tick + 200);
        }
        // 时间镜像后渐变字段一起镜像：几何镜像位置上的力度保持不变。
        let v_before = region.velocity_at_note(230.0, 60.0, 200.0, 320.0);
        region.mirror_time_axis(520.0);
        let v_after = region.velocity_at_note(290.0, 60.0, 200.0, 320.0);
        assert_eq!(v_before, v_after);
        let mirrored = region.generated_notes(480);
        assert_eq!(mirrored.len(), before.len());
    }

    #[test]
    fn key_bounds_skip_regions_outside_requested_pitch() {
        let region = MirinaeRegion::new(RegionId(1), 0, rect_region(0.0, 100.0), 100);
        assert!(region.may_touch_key(60));
        assert!(!region.may_touch_key(59));
        assert!(!region.may_touch_key(61));
        assert!(region.may_touch_key_range(0, 60));
        assert!(!region.may_touch_key_range(61, 127));
    }

    #[test]
    fn dense_grid_window_only_enumerates_intersecting_cells() {
        for (align, expected_start) in [
            (RegionGridAlign::Grid, 999_990u32),
            (RegionGridAlign::RowStart, 999_990u32),
        ] {
            let mut region = MirinaeRegion::new(RegionId(1), 0, rect_region(0.0, 1_000_000.0), 100);
            region.grid = Some(RegionGrid::new(1, align, 1.0));
            let window = region.generated_notes_in_window(480, 60, 60, 999_990, 1_000_000);
            assert_eq!(window.len(), 10, "窗口只返回 10 个格，不能展开整个百万格");
            assert_eq!(window[0].start_tick, expected_start);
            assert_eq!(window[9].end_tick, 1_000_000);
            // 统计与窗口/前缀计数不物化音符且与生成语义一致。
            let (count, max_end, keys) = region.generated_stats(480);
            assert_eq!(count, 1_000_000);
            assert_eq!(max_end, 1_000_000);
            assert_eq!(keys, vec![60]);
            assert_eq!(region.generated_note_count(480, 60), 1_000_000);
            assert_eq!(
                region.generated_note_count_before(480, 60, Some(999_995)),
                999_995
            );
            region.grid = Some(RegionGrid::new(1, align, 0.5));
            let (count, _, _) = region.generated_stats(480);
            assert_eq!(count, 1_000_000);
            assert_eq!(
                region.generated_note_count_before(480, 60, Some(999_995)),
                999_995
            );
        }
    }

    #[test]
    fn window_and_prefix_counts_match_full_generation_across_boundaries() {
        let mut region = MirinaeRegion::new(RegionId(1), 0, rect_region(15.0, 103.0), 100);
        for align in [RegionGridAlign::Grid, RegionGridAlign::RowStart] {
            region.grid = Some(RegionGrid::new(30, align, 0.5));
            let full = region.generated_notes(480);
            let (count, max_end, _) = region.generated_stats(480);
            assert_eq!(count as usize, full.len());
            assert_eq!(max_end, full.iter().map(|n| n.end_tick).max().unwrap_or(0));
            for tick in [0u32, 15, 16, 30, 31, 45, 60, 88, 100, 103, 150] {
                let want: Vec<_> = full
                    .iter()
                    .copied()
                    .filter(|n| n.end_tick > tick && n.start_tick < tick.saturating_add(17))
                    .collect();
                let got = region.generated_notes_in_window(480, 60, 60, tick, tick + 17);
                assert_eq!(got, want, "align={align:?} tick={tick}");
                let want_before = full.iter().filter(|n| n.start_tick < tick).count() as u64;
                assert_eq!(
                    region.generated_note_count_before(480, 60, Some(tick)),
                    want_before,
                    "prefix align={align:?} tick={tick}"
                );
            }
        }
    }
}
