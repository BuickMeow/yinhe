//! MIRINAE 区域模型与几何。
//!
//! 唯一图元是 [`Region`]：一个或多个闭合轮廓。生成音符时对每个音高行做水平扫描线，
//! 按非零环绕规则配对出时间区间，每个区间生成一颗音符。轮廓边界没有“起点线/终点线”
//! 身份；左右边界只是扫描结果。快速拖拽创建的区域也是普通 [`Region`]，不保留额外模式。

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::MAX_KEY;

/// 逻辑坐标点：`(tick, key)`。
pub type Pt = (f64, f64);

/// 三次贝塞尔求值。
pub(crate) fn cubic(p0: Pt, c0: Pt, c1: Pt, p1: Pt, t: f64) -> Pt {
    let u = 1.0 - t;
    let (uu, tt) = (u * u, t * t);
    let a = uu * u;
    let b = 3.0 * uu * t;
    let c = 3.0 * u * tt;
    let d = tt * t;
    (
        a * p0.0 + b * c0.0 + c * c1.0 + d * p1.0,
        a * p0.1 + b * c0.1 + c * c1.1 + d * p1.1,
    )
}

/// 路径锚点。位置为逻辑坐标；手柄为**相对锚点**的偏移，`None` 表示该侧无手柄。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Anchor {
    pub tick: f64,
    pub key: f64,
    pub in_handle: Option<Pt>,
    pub out_handle: Option<Pt>,
}

impl Anchor {
    pub fn new(tick: f64, key: f64) -> Self {
        Self {
            tick,
            key,
            in_handle: None,
            out_handle: None,
        }
    }

    pub fn pos(&self) -> Pt {
        (self.tick, self.key)
    }

    /// 出方向控制点（绝对坐标）。
    pub fn out_ctrl(&self) -> Pt {
        match self.out_handle {
            Some((dx, dy)) => (self.tick + dx, self.key + dy),
            None => self.pos(),
        }
    }

    /// 入方向控制点（绝对坐标）。
    pub fn in_ctrl(&self) -> Pt {
        match self.in_handle {
            Some((dx, dy)) => (self.tick + dx, self.key + dy),
            None => self.pos(),
        }
    }

    /// 两侧都有手柄时视为「平滑点」。
    pub fn is_smooth(&self) -> bool {
        self.in_handle.is_some() && self.out_handle.is_some()
    }

    /// 整体平移（锚点与手柄一起移动）。
    pub fn translate(&mut self, dtick: f64, dkey: f64) {
        self.tick += dtick;
        self.key += dkey;
    }
}

/// 一条轮廓路径（区域语义下始终按闭合处理）。
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Contour {
    pub anchors: Vec<Anchor>,
    pub closed: bool,
}

impl Contour {
    pub fn is_empty(&self) -> bool {
        self.anchors.is_empty()
    }

    pub fn len(&self) -> usize {
        self.anchors.len()
    }

    /// 段数：闭合为 `n`，否则 `n - 1`（不足两点为 0）。
    pub fn segment_count(&self) -> usize {
        let n = self.anchors.len();
        if n < 2 {
            0
        } else if self.closed {
            n
        } else {
            n - 1
        }
    }

    /// 第 `i` 段的控制点 `(p0, c0, c1, p1)`。
    pub fn segment(&self, i: usize) -> Option<(Pt, Pt, Pt, Pt)> {
        if i >= self.segment_count() {
            return None;
        }
        let n = self.anchors.len();
        let a = self.anchors[i];
        let b = self.anchors[(i + 1) % n];
        Some((a.pos(), a.out_ctrl(), b.in_ctrl(), b.pos()))
    }

    /// 闭合路径的第 `i` 段（无视 `closed` 标志，区域语义始终包含末锚点到首锚点）。
    pub fn closed_segment(&self, i: usize) -> Option<(Pt, Pt, Pt, Pt)> {
        let n = self.anchors.len();
        if n < 2 || i >= n {
            return None;
        }
        let a = self.anchors[i];
        let b = self.anchors[(i + 1) % n];
        Some((a.pos(), a.out_ctrl(), b.in_ctrl(), b.pos()))
    }

    /// 闭合段的起止锚点下标 `(start, end)`。
    pub fn edge_anchors(&self, seg: usize) -> Option<(usize, usize)> {
        let n = self.anchors.len();
        if n < 2 || seg >= n {
            return None;
        }
        Some((seg, (seg + 1) % n))
    }

    /// 闭合段的三次贝塞尔控制点 `[p0, c1, c2, p3]`。
    pub fn segment_controls(&self, seg: usize) -> Option<[Pt; 4]> {
        self.closed_segment(seg)
            .map(|(p0, c0, c1, p1)| [p0, c0, c1, p1])
    }

    pub fn translate(&mut self, dtick: f64, dkey: f64) {
        for a in &mut self.anchors {
            a.translate(dtick, dkey);
        }
    }

    /// 关于 `tick = axis` 镜像时间轴：锚点 tick 与方向手柄 tick 分量一起取反，
    /// 曲线几何保持严格镜像。
    pub fn mirror_time_axis(&mut self, axis: f64) {
        for a in &mut self.anchors {
            a.tick = axis - a.tick;
            for h in [&mut a.in_handle, &mut a.out_handle].into_iter().flatten() {
                h.0 = -h.0;
            }
        }
    }

    /// 关于 `key = axis` 镜像音高轴：锚点 key 与方向手柄 key 分量一起取反。
    pub fn mirror_key_axis(&mut self, axis: f64) {
        for a in &mut self.anchors {
            a.key = axis - a.key;
            for h in [&mut a.in_handle, &mut a.out_handle].into_iter().flatten() {
                h.1 = -h.1;
            }
        }
    }

    /// 清除某段两端对应的方向手柄，使该段恢复为直线段；相邻段的手柄不受影响。
    pub fn clear_segment_handles(&mut self, seg: usize) -> bool {
        let Some((start, end)) = self.edge_anchors(seg) else {
            return false;
        };
        self.anchors[start].out_handle = None;
        self.anchors[end].in_handle = None;
        true
    }

    /// 在参数 `t` 处分割线段并插入锚点，保持原曲线几何形状不变（De Casteljau）。
    /// 返回新锚点下标。
    pub fn insert_anchor_on_segment(&mut self, seg: usize, t: f64) -> Option<usize> {
        let (start, end) = self.edge_anchors(seg)?;
        let controls = self.segment_controls(seg)?;
        let [p0, p1, p2, p3] = controls;
        let t = t.clamp(0.0, 1.0);
        let s = cubic(p0, p1, p2, p3, t);
        let curved =
            self.anchors[start].out_handle.is_some() || self.anchors[end].in_handle.is_some();
        if !curved {
            // 直线段：新锚点也是角点，两段几何上仍沿原直线。
            let idx = seg + 1;
            self.anchors.insert(idx, Anchor::new(s.0, s.1));
            return Some(idx);
        }
        let q0 = lerp(p0, p1, t);
        let q1 = lerp(p1, p2, t);
        let q2 = lerp(p2, p3, t);
        let r0 = lerp(q0, q1, t);
        let r1 = lerp(q1, q2, t);
        self.anchors[start].out_handle = Some((q0.0 - p0.0, q0.1 - p0.1));
        self.anchors[end].in_handle = Some((q2.0 - p3.0, q2.1 - p3.1));
        let mut inserted = Anchor::new(s.0, s.1);
        inserted.in_handle = Some((r0.0 - s.0, r0.1 - s.1));
        inserted.out_handle = Some((r1.0 - s.0, r1.1 - s.1));
        let idx = seg + 1;
        self.anchors.insert(idx, inserted);
        Some(idx)
    }

    /// 捏弯线段：固定两端锚点，修改该段两个控制点，使参数 `t` 处的曲线点
    /// 移动 `delta`。直线段会先建立等价控制点。返回是否发生了修改。
    pub fn pinch_segment(&mut self, seg: usize, t: f64, delta: Pt) -> bool {
        if !delta.0.is_finite() || !delta.1.is_finite() {
            return false;
        }
        if delta.0.abs() < 1e-9 && delta.1.abs() < 1e-9 {
            return false;
        }
        let Some((start, end)) = self.edge_anchors(seg) else {
            return false;
        };
        let Some([p0, mut c1, mut c2, p3]) = self.segment_controls(seg) else {
            return false;
        };
        // 直线段（两端均无本段手柄）：先换成标准参数化的等价控制点。
        if self.anchors[start].out_handle.is_none() && self.anchors[end].in_handle.is_none() {
            c1 = (p0.0 + (p3.0 - p0.0) / 3.0, p0.1 + (p3.1 - p0.1) / 3.0);
            c2 = (
                p0.0 + (p3.0 - p0.0) * 2.0 / 3.0,
                p0.1 + (p3.1 - p0.1) * 2.0 / 3.0,
            );
        }
        let t = t.clamp(0.0, 1.0);
        let u = 1.0 - t;
        let b1 = 3.0 * u * u * t;
        let b2 = 3.0 * u * t * t;
        let denom = b1 * b1 + b2 * b2;
        if denom < 1e-12 {
            return false;
        }
        let a = b1 / denom;
        let b = b2 / denom;
        let new_c1 = (c1.0 + delta.0 * a, c1.1 + delta.1 * a);
        let new_c2 = (c2.0 + delta.0 * b, c2.1 + delta.1 * b);
        self.anchors[start].out_handle = Some((new_c1.0 - p0.0, new_c1.1 - p0.1));
        self.anchors[end].in_handle = Some((new_c2.0 - p3.0, new_c2.1 - p3.1));
        true
    }

    /// 折线化。`step_ticks` 为期望的最大时间步长（越小越精细）；音高方向额外
    /// 保证每行至少 4 个采样。返回含首尾的连续点列。
    pub fn flatten(&self, step_ticks: f64) -> Vec<Pt> {
        let segs = self.segment_count();
        if segs == 0 {
            return self
                .anchors
                .first()
                .map(|a| vec![a.pos()])
                .unwrap_or_default();
        }
        let step = step_ticks.max(0.25);
        let mut pts: Vec<Pt> = Vec::new();
        for i in 0..segs {
            let Some((p0, c0, c1, p1)) = self.segment(i) else {
                continue;
            };
            append_segment_samples(&mut pts, (p0, c0, c1, p1), step);
        }
        let end = if self.closed {
            self.anchors.first()
        } else {
            self.anchors.last()
        };
        if let Some(a) = end {
            pts.push(a.pos());
        }
        pts
    }

    /// 按闭合轮廓折线化，返回首尾相同的点列。
    pub fn flatten_closed(&self, step_ticks: f64) -> Vec<Pt> {
        let n = self.anchors.len();
        if n < 2 {
            return self
                .anchors
                .first()
                .map(|a| vec![a.pos()])
                .unwrap_or_default();
        }
        let step = step_ticks.max(0.25);
        let mut pts: Vec<Pt> = Vec::new();
        for i in 0..n {
            let Some(seg) = self.closed_segment(i) else {
                continue;
            };
            append_segment_samples(&mut pts, seg, step);
        }
        pts.push(self.anchors[0].pos());
        pts
    }
}

fn lerp(a: Pt, b: Pt, t: f64) -> Pt {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

fn append_segment_samples(pts: &mut Vec<Pt>, (p0, c0, c1, p1): (Pt, Pt, Pt, Pt), step: f64) {
    let dtick = (p1.0 - p0.0).abs();
    let dkey = (p1.1 - p0.1)
        .abs()
        .max((c0.1 - p0.1).abs())
        .max((c1.1 - p0.1).abs());
    let n = ((dtick / step).ceil() as usize)
        .max((dkey * 4.0).ceil() as usize)
        .clamp(8, 2048);
    for j in 0..n {
        pts.push(cubic(p0, c0, c1, p1, j as f64 / n as f64));
    }
}

/// MIRINAE 区域：一个或多个闭合轮廓，按非零环绕规则确定内部。
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Region {
    pub contours: Vec<Contour>,
}

impl Region {
    pub fn is_empty(&self) -> bool {
        self.contours.iter().all(Contour::is_empty)
    }

    /// 区域几何起点：主轮廓第一个锚点 `(tick, key)`。
    /// 用于对象框选/命中判定，不依赖派生音符。
    pub fn start_point(&self) -> Option<Pt> {
        self.contours
            .first()
            .and_then(|c| c.anchors.first())
            .map(|a| (a.tick, a.key))
    }

    pub fn primary_contour(&self) -> Option<&Contour> {
        self.contours.first()
    }

    pub fn primary_contour_mut(&mut self) -> Option<&mut Contour> {
        self.contours.first_mut()
    }

    /// 取首个轮廓作为当前编辑对象；没有时创建一条空轮廓。
    pub fn ensure_primary_contour_mut(&mut self) -> &mut Contour {
        if self.contours.is_empty() {
            self.contours.push(Contour::default());
        }
        &mut self.contours[0]
    }

    /// 快速画法：以 `start → end` 为西侧基准线，沿时间轴向右挤出 `gate` tick，
    /// 生成一个闭合的普通区域。之后不再保留基准线/附属线身份。
    pub fn swept_line(start: Pt, end: Pt, gate: f64) -> Self {
        let gate = gate.max(1.0);
        let anchors = vec![
            Anchor::new(start.0, start.1),
            Anchor::new(end.0, end.1),
            Anchor::new(end.0 + gate, end.1),
            Anchor::new(start.0 + gate, start.1),
        ];
        Self {
            contours: vec![Contour {
                anchors,
                closed: true,
            }],
        }
    }

    /// 只返回与 `[tick_lo, tick_hi)` 相交的音符区间（视口/播放窗口裁剪）。
    pub fn note_slots_in_window(
        &self,
        ppq: u32,
        key_lo: u8,
        key_hi: u8,
        tick_lo: u32,
        tick_hi: u32,
    ) -> Vec<(u8, u32, u32)> {
        self.note_slots_in_range(ppq, key_lo, key_hi)
            .into_iter()
            .filter(|&(_, start, end)| end > tick_lo && start < tick_hi)
            .collect()
    }

    pub fn translate(&mut self, dtick: f64, dkey: f64) {
        for c in &mut self.contours {
            c.translate(dtick, dkey);
        }
    }

    /// 关于 `tick = axis` 镜像整块区域的时间轴（所有轮廓与手柄）。
    pub fn mirror_time_axis(&mut self, axis: f64) {
        for c in &mut self.contours {
            c.mirror_time_axis(axis);
        }
    }

    /// 关于 `key = axis` 镜像整块区域的音高轴（所有轮廓与手柄）。
    pub fn mirror_key_axis(&mut self, axis: f64) {
        for c in &mut self.contours {
            c.mirror_key_axis(axis);
        }
    }

    /// 区域锚点/手柄的粗略逻辑包围盒 `(min_tick, max_tick, min_key, max_key)`。
    /// 用于在完整扫描线/包含判断前快速排除候选。
    pub fn rough_bounds(&self) -> Option<(f64, f64, f64, f64)> {
        let mut b: Option<(f64, f64, f64, f64)> = None;
        for c in &self.contours {
            for a in &c.anchors {
                let (mut lo_t, mut hi_t) = (a.tick, a.tick);
                let (mut lo_k, mut hi_k) = (a.key, a.key);
                for h in [a.in_handle, a.out_handle].into_iter().flatten() {
                    lo_t = lo_t.min(a.tick + h.0);
                    hi_t = hi_t.max(a.tick + h.0);
                    lo_k = lo_k.min(a.key + h.1);
                    hi_k = hi_k.max(a.key + h.1);
                }
                b = Some(match b {
                    Some((x0, x1, y0, y1)) => {
                        (x0.min(lo_t), x1.max(hi_t), y0.min(lo_k), y1.max(hi_k))
                    }
                    None => (lo_t, hi_t, lo_k, hi_k),
                });
            }
        }
        b
    }

    /// 点是否位于区域内（非零环绕，射线法）。边界由交互层先做命中，不在此特殊处理。
    pub fn contains_point(&self, point: Pt, step_ticks: f64) -> bool {
        let (px, py) = point;
        let mut winding = 0i32;
        for c in &self.contours {
            if c.anchors.len() < 2 {
                continue;
            }
            let pts = c.flatten_closed(step_ticks);
            for w in pts.windows(2) {
                let (x0, y0) = w[0];
                let (x1, y1) = w[1];
                if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
                    continue;
                }
                if (y0 > py) != (y1 > py) {
                    let x = x0 + (x1 - x0) * (py - y0) / (y1 - y0);
                    if x > px {
                        winding += if y1 > y0 { 1 } else { -1 };
                    }
                }
            }
        }
        winding != 0
    }

    /// 区域 → 音符槽位 `(key, start_tick, end_tick)`。
    ///
    /// 对包围盒内每个音高行做水平扫描线：水平边与顶点由半开规则处理，交点按
    /// 非零环绕配对成区间；同音高行多个区间对应多颗音符。水平边界段（如快速
    /// 区域的上下封口）在该行并入区间，因此拖拽起终点的音高行也会被覆盖。
    pub fn note_slots(&self, ppq: u32) -> Vec<(u8, u32, u32)> {
        self.note_slots_in_range(ppq, 0, MAX_KEY)
    }

    /// 只扫描 `key_lo..=key_hi` 的窗口版本，供视口渲染/导出按需取键。
    pub fn note_slots_in_range(&self, ppq: u32, key_lo: u8, key_hi: u8) -> Vec<(u8, u32, u32)> {
        if key_lo > key_hi || self.contours.iter().all(|c| c.anchors.len() < 2) {
            return Vec::new();
        }
        let step = (f64::from(ppq.max(1)) / 16.0).max(0.5);
        let flattened: Vec<Vec<Pt>> = self
            .contours
            .iter()
            .filter(|c| c.anchors.len() >= 2)
            .map(|c| c.flatten_closed(step))
            .filter(|pts| pts.len() >= 2)
            .collect();
        if flattened.is_empty() {
            return Vec::new();
        }

        let mut k_lo = f64::INFINITY;
        let mut k_hi = f64::NEG_INFINITY;
        for pts in &flattened {
            for &(_, y) in pts {
                if y.is_finite() {
                    k_lo = k_lo.min(y);
                    k_hi = k_hi.max(y);
                }
            }
        }
        if !k_lo.is_finite() || !k_hi.is_finite() {
            return Vec::new();
        }
        let lo = k_lo.floor().max(f64::from(key_lo)) as i32;
        let hi = k_hi.ceil().min(f64::from(key_hi)) as i32;
        if lo > hi || lo > i32::from(key_hi) || hi < i32::from(key_lo) {
            return Vec::new();
        }

        let rows = (hi - lo + 1) as usize;
        // 水平边只可能落在某个整数音高行上；预先按行收集，供边界行并入。
        let mut horizontal: Vec<Vec<(f64, f64)>> = vec![Vec::new(); rows];
        for pts in &flattened {
            for w in pts.windows(2) {
                let (x0, y0) = w[0];
                let (x1, y1) = w[1];
                if !x0.is_finite()
                    || !y0.is_finite()
                    || !x1.is_finite()
                    || !y1.is_finite()
                    || (y0 - y1).abs() > 1e-9
                {
                    continue;
                }
                let k = y0.round();
                if (y0 - k).abs() > 1e-7 || k < f64::from(lo) || k > f64::from(hi) {
                    continue;
                }
                let a = x0.min(x1);
                let b = x0.max(x1);
                if b > a {
                    horizontal[(k as i32 - lo) as usize].push((a, b));
                }
            }
        }

        let mut out = Vec::new();
        for (offset, horiz) in horizontal.iter().enumerate() {
            let k = lo + offset as i32;
            let kf = f64::from(k);
            let mut crossings: Vec<(f64, i32)> = Vec::new();
            for pts in &flattened {
                for w in pts.windows(2) {
                    let (x0, y0) = w[0];
                    let (x1, y1) = w[1];
                    if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
                        continue;
                    }
                    // 半开规则：一条边只在其下闭上开的那一侧穿越本行；水平边不产生交点。
                    if (y0 <= kf) != (y1 <= kf) {
                        let t = (kf - y0) / (y1 - y0);
                        let x = x0 + (x1 - x0) * t;
                        if x.is_finite() {
                            crossings.push((x, if y1 > y0 { 1 } else { -1 }));
                        }
                    }
                }
            }
            let mut intervals = nonzero_intervals(&mut crossings);
            intervals.extend(horiz.iter().copied());
            let merged = merge_intervals(intervals);
            for (x0, x1) in merged {
                if let Some((start, end)) = interval_ticks(x0, x1) {
                    out.push((k as u8, start, end));
                }
            }
        }
        out
    }
}

/// 按非零环绕规则把交点配对成区间。
fn nonzero_intervals(crossings: &mut [(f64, i32)]) -> Vec<(f64, f64)> {
    if crossings.is_empty() {
        return Vec::new();
    }
    crossings.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal));
    let mut out = Vec::new();
    let mut winding = 0i32;
    let mut start = 0.0f64;
    let mut i = 0;
    while i < crossings.len() {
        let x = crossings[i].0;
        let mut delta = 0i32;
        let mut j = i;
        while j < crossings.len() && (crossings[j].0 - x).abs() <= 1e-7 {
            delta += crossings[j].1;
            j += 1;
        }
        let before = winding;
        winding += delta;
        if before == 0 && winding != 0 {
            start = x;
        } else if before != 0 && winding == 0 && x > start + 1e-7 {
            out.push((start, x));
        }
        i = j;
    }
    out
}

/// 合并重叠/相邻区间并排序。
fn merge_intervals(mut intervals: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    intervals.retain(|&(a, b)| a.is_finite() && b.is_finite() && b > a + 1e-7);
    intervals.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal));
    let mut out: Vec<(f64, f64)> = Vec::with_capacity(intervals.len());
    for (a, b) in intervals {
        if let Some(last) = out.last_mut()
            && a <= last.1 + 1e-7
        {
            last.1 = last.1.max(b);
            continue;
        }
        out.push((a, b));
    }
    out
}

/// 时间区间 → 整数 tick 起止；起点/终点四舍五入，最短 1 tick。
fn interval_ticks(x0: f64, x1: f64) -> Option<(u32, u32)> {
    if !x0.is_finite() || !x1.is_finite() || x1 <= 0.0 {
        return None;
    }
    let max_tick = f64::from(u32::MAX);
    let start = x0.max(0.0).min(max_tick).round() as u32;
    let end = x1
        .max(0.0)
        .min(max_tick)
        .round()
        .max(f64::from(start) + 1.0) as u32;
    (end > start).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contour(pts: &[(f64, f64)], closed: bool) -> Contour {
        Contour {
            anchors: pts.iter().map(|&(t, k)| Anchor::new(t, k)).collect(),
            closed,
        }
    }

    fn region(pts: &[(f64, f64)]) -> Region {
        Region {
            contours: vec![contour(pts, true)],
        }
    }

    #[test]
    fn swept_line_covers_both_endpoint_rows_with_equal_gate() {
        let r = Region::swept_line((0.0, 62.0), (480.0, 64.0), 120.0);
        let notes = r.note_slots(480);
        assert_eq!(notes, vec![(62, 0, 120), (63, 240, 360), (64, 480, 600)]);
    }

    #[test]
    fn rectangle_fills_inclusive_rows() {
        let r = region(&[(0.0, 60.0), (480.0, 60.0), (480.0, 62.0), (0.0, 62.0)]);
        let notes = r.note_slots(480);
        assert_eq!(notes, vec![(60, 0, 480), (61, 0, 480), (62, 0, 480)]);
    }

    #[test]
    fn funnel_triangle_has_one_interval_per_row() {
        // 左尖点 (0,62) + 右侧竖线 (480,60)..(480,64)
        let r = region(&[(0.0, 62.0), (480.0, 60.0), (480.0, 64.0)]);
        let notes = r.note_slots(480);
        assert_eq!(notes.len(), 3, "中间各行 keys 61..=63: {notes:?}");
        assert_eq!(notes[0].0, 61);
        assert_eq!(notes[2].0, 63);
        for &(key, start, end) in &notes {
            assert_eq!(end, 480, "key {key} 右边界");
            assert!(start < end);
        }
        // 中间行起点最早，越靠上下两端越晚。
        let mid = notes.iter().find(|(k, _, _)| *k == 62).unwrap();
        let edge = notes.iter().find(|(k, _, _)| *k == 61).unwrap();
        assert!(mid.1 < edge.1);
    }

    #[test]
    fn separate_contours_generate_multiple_intervals_on_one_row() {
        let r = Region {
            contours: vec![
                contour(
                    &[(0.0, 60.0), (120.0, 60.0), (120.0, 60.0), (0.0, 60.0)],
                    true,
                ),
                contour(
                    &[(240.0, 60.0), (360.0, 60.0), (360.0, 60.0), (240.0, 60.0)],
                    true,
                ),
            ],
        };
        let notes = r.note_slots(480);
        assert_eq!(notes, vec![(60, 0, 120), (60, 240, 360)]);
    }

    #[test]
    fn non_monotonic_shape_can_yield_two_note_columns_on_one_row() {
        // 两个重叠矩形的并集仍连续；两侧分离的竖向带则产生两个区间。
        let r = Region {
            contours: vec![
                contour(
                    &[(0.0, 60.0), (120.0, 60.0), (120.0, 62.0), (0.0, 62.0)],
                    true,
                ),
                contour(
                    &[(360.0, 60.0), (480.0, 60.0), (480.0, 62.0), (360.0, 62.0)],
                    true,
                ),
            ],
        };
        let notes = r.note_slots(480);
        let row60: Vec<_> = notes.iter().filter(|(k, _, _)| *k == 60).collect();
        assert_eq!(row60.len(), 2);
        assert_eq!(row60[0], &(60, 0, 120));
        assert_eq!(row60[1], &(60, 360, 480));
        assert_eq!(notes.len(), 6);
    }

    #[test]
    fn closed_path_segments_include_closing_segment() {
        let mut c = contour(&[(0.0, 60.0), (480.0, 60.0), (480.0, 64.0)], false);
        assert_eq!(c.segment_count(), 2);
        c.closed = true;
        assert_eq!(c.segment_count(), 3);
        let pts = c.flatten(120.0);
        assert_eq!(*pts.last().unwrap(), (0.0, 60.0));
    }

    #[test]
    fn flatten_contains_endpoints() {
        let c = contour(&[(0.0, 60.0), (240.0, 72.0)], false);
        let pts = c.flatten(10.0);
        assert_eq!(pts[0], (0.0, 60.0));
        assert_eq!(*pts.last().unwrap(), (240.0, 72.0));
    }

    fn sample_seg(c: &Contour, seg: usize, t: f64) -> Pt {
        let [p0, c0, c1, p1] = c.segment_controls(seg).unwrap();
        cubic(p0, c0, c1, p1, t)
    }

    #[test]
    fn insert_anchor_preserves_curved_segment_geometry() {
        let mut c = contour(&[(0.0, 60.0), (480.0, 66.0)], false);
        c.anchors[0].out_handle = Some((120.0, 10.0));
        c.anchors[1].in_handle = Some((-120.0, -5.0));
        let before: Vec<Pt> = (0..=20)
            .map(|i| sample_seg(&c, 0, i as f64 / 20.0))
            .collect();
        let idx = c.insert_anchor_on_segment(0, 0.3).unwrap();
        assert_eq!(idx, 1);
        assert_eq!(c.anchors.len(), 3);
        for (i, expect) in before.iter().enumerate() {
            let u = i as f64 / 20.0;
            let (seg, t) = if u <= 0.3 {
                (0, u / 0.3)
            } else {
                (1, (u - 0.3) / 0.7)
            };
            let got = sample_seg(&c, seg, t);
            assert!(
                (got.0 - expect.0).abs() < 1e-6 && (got.1 - expect.1).abs() < 1e-6,
                "u={u}: {got:?} != {expect:?}"
            );
        }
    }

    #[test]
    fn pinch_straight_segment_moves_grabbed_point() {
        let mut c = contour(&[(0.0, 60.0), (480.0, 62.0)], false);
        let t = 0.5;
        let before = sample_seg(&c, 0, t);
        let delta = (40.0, 3.0);
        assert!(c.pinch_segment(0, t, delta));
        let after = sample_seg(&c, 0, t);
        assert!((after.0 - (before.0 + delta.0)).abs() < 1e-6);
        assert!((after.1 - (before.1 + delta.1)).abs() < 1e-6);
        assert_eq!(c.anchors[0].pos(), (0.0, 60.0));
        assert_eq!(c.anchors[1].pos(), (480.0, 62.0));
        assert!(c.anchors[0].out_handle.is_some());
        assert!(c.anchors[1].in_handle.is_some());
    }

    #[test]
    fn clear_segment_handles_only_clears_that_segment() {
        let mut c = contour(&[(0.0, 60.0), (240.0, 62.0), (480.0, 60.0)], false);
        c.anchors[0].out_handle = Some((80.0, 2.0));
        c.anchors[1].in_handle = Some((-80.0, 2.0));
        c.anchors[1].out_handle = Some((80.0, -2.0));
        c.anchors[2].in_handle = Some((-80.0, -2.0));
        assert!(c.clear_segment_handles(0));
        assert!(c.anchors[0].out_handle.is_none());
        assert!(c.anchors[1].in_handle.is_none());
        assert!(c.anchors[1].out_handle.is_some());
        assert!(c.anchors[2].in_handle.is_some());
    }

    #[test]
    fn contains_point_and_translate() {
        let mut r = region(&[(0.0, 60.0), (480.0, 60.0), (480.0, 62.0), (0.0, 62.0)]);
        assert!(r.contains_point((240.0, 61.0), 30.0));
        assert!(!r.contains_point((600.0, 61.0), 30.0));
        assert!(!r.contains_point((240.0, 70.0), 30.0));
        r.translate(100.0, 2.0);
        assert!(r.contains_point((340.0, 63.0), 30.0));
        assert!(!r.contains_point((240.0, 61.0), 30.0));
    }

    #[test]
    fn mirror_axes_preserve_curve_geometry_and_handles() {
        let mut c = contour(&[(100.0, 60.0), (300.0, 64.0)], true);
        c.anchors[0].out_handle = Some((40.0, 2.0));
        c.anchors[1].in_handle = Some((-40.0, -2.0));
        let mut r = Region { contours: vec![c] };
        let before = r.note_slots(480);
        r.mirror_time_axis(500.0);
        assert_eq!(r.contours[0].anchors[0].tick, 400.0);
        assert_eq!(r.contours[0].anchors[1].tick, 200.0);
        assert_eq!(r.contours[0].anchors[0].out_handle, Some((-40.0, 2.0)));
        // 时间镜像后生成槽位关于 axis 镜像（区间 [start,end) 变为 [axis-end, axis-start)）。
        let after = r.note_slots(480);
        assert_eq!(after.len(), before.len());
        for &(k, s, e) in &before {
            assert!(
                after
                    .iter()
                    .any(|&(ak, as_, ae)| ak == k && as_ == 500 - e && ae == 500 - s),
                "key {k} [{s},{e}) 镜像缺失: {after:?}"
            );
        }
        r.mirror_key_axis(120.0);
        assert_eq!(r.contours[0].anchors[0].key, 60.0);
        assert_eq!(r.contours[0].anchors[0].out_handle, Some((-40.0, -2.0)));
    }
}
