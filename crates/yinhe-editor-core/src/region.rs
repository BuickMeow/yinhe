//! MIRINAE 区域模型与几何。
//!
//! 唯一图元是 [`Region`]：一个或多个闭合轮廓。生成音符时对每个音高行做水平扫描线，
//! 按非零环绕规则配对出时间区间，每个区间生成一颗音符。轮廓边界没有“起点线/终点线”
//! 身份；左右边界只是扫描结果。快速拖拽创建的区域也是普通 [`Region`]，不保留额外模式。

use std::cmp::Ordering;

use yinhe_types::MAX_KEY;

/// 逻辑坐标点：`(tick, key)`。
pub type Pt = (f64, f64);

/// 三次贝塞尔求值。
fn cubic(p0: Pt, c0: Pt, c1: Pt, p1: Pt, t: f64) -> Pt {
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
#[derive(Clone, Copy, Debug, PartialEq)]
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
#[derive(Clone, Debug, PartialEq, Default)]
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
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Region {
    pub contours: Vec<Contour>,
}

impl Region {
    pub fn is_empty(&self) -> bool {
        self.contours.iter().all(Contour::is_empty)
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

    /// 区域 → 音符槽位 `(key, start_tick, end_tick)`。
    ///
    /// 对包围盒内每个音高行做水平扫描线：水平边与顶点由半开规则处理，交点按
    /// 非零环绕配对成区间；同音高行多个区间对应多颗音符。水平边界段（如快速
    /// 区域的上下封口）在该行并入区间，因此拖拽起终点的音高行也会被覆盖。
    pub fn note_slots(&self, ppq: u32) -> Vec<(u8, u32, u32)> {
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
        let lo = k_lo.floor().clamp(0.0, f64::from(MAX_KEY)) as i32;
        let hi = k_hi.ceil().clamp(0.0, f64::from(MAX_KEY)) as i32;
        if lo > hi {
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
}
