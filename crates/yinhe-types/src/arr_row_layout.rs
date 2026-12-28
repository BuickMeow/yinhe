//! AR（编排视图）行布局：音轨可展开自动化 lane 后，每轨占据
//! 1（未展开）或 1 + lane_count（展开）行。
//!
//! 主行恒为全高（= 音轨行高 lane_height），展开/收起的自动化子行高度按每轨
//! 展开进度 `progress` 缩放，用于行展开动画。默认构造（`new` /
//! `new_with_visible`）所有子行进度为 1，行为与等高行模型一致。
//!
//! 行号 → (音轨, 子 lane) 的映射与音乐坐标 y 的前缀和都由本结构维护，
//! y ↔ 行号的换算在非均匀行高下仍可通过前缀和 O(log n) 查询。

/// 一行的命中结果：所属音轨 + 是否自动化子行（子 lane 索引）/ 末尾加号行。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArRow {
    /// 音轨主行（音符行）。
    Track(usize),
    /// 音轨的自动化子行，usize 是该轨 automation_lanes 的下标。
    Automation(usize, usize),
}

/// 每帧由“各轨展开的 lane 数”构建的行布局。
#[derive(Clone, Debug, Default)]
pub struct ArRowLayout {
    /// 每轨第一行的行号（前缀和），len = num_tracks。
    row_starts: Vec<u32>,
    /// 每轨的行数（1 + 展开的 lane 数；折叠隐藏时为 0），len = num_tracks。
    row_counts: Vec<u32>,
    /// 可见行序列（折叠子轨不进入）。
    rows: Vec<ArRow>,
    /// 总行数。
    total_rows: u32,
    /// 每轨自动化子行的展开进度（0..=1），len = num_tracks。
    progress: Vec<f32>,
    /// 每轨主行顶部 y（单位：lane_height），len = num_tracks。
    track_y_units: Vec<f32>,
    /// 每行顶部 y（单位：lane_height），len = total_rows。
    row_y_units: Vec<f32>,
    /// 每行高度（单位：lane_height），len = total_rows。
    row_h_units: Vec<f32>,
    /// 全部可见行总高（单位：lane_height）。
    total_h_units: f32,
}

impl ArRowLayout {
    /// 从每轨展开的 lane 数构建（未展开的轨传 0）。
    /// 展开轨 = 1 主行 + lane 数 行，不加占位行（加号内嵌在自动化行右侧）。
    pub fn new(expanded_lane_counts: impl IntoIterator<Item = u32>) -> Self {
        let counts: Vec<u32> = expanded_lane_counts.into_iter().collect();
        Self::new_with_visible(&counts, &vec![true; counts.len()])
    }

    /// 带可见性构造：折叠文件夹的子轨 `visible=false`，不占行。
    pub fn new_with_visible(expanded_lane_counts: &[u32], visible: &[bool]) -> Self {
        Self::build(expanded_lane_counts, visible, None)
    }

    /// 带展开进度的构造：自动化子行行高按 `progress[track]`（0..=1）缩放，
    /// 主行与各轨 y 前缀随进度连续变化。缺省进度按 1（完全展开）处理。
    pub fn new_with_visible_and_progress(
        expanded_lane_counts: &[u32],
        visible: &[bool],
        progress: &[f32],
    ) -> Self {
        Self::build(expanded_lane_counts, visible, Some(progress))
    }

    fn build(expanded_lane_counts: &[u32], visible: &[bool], progress: Option<&[f32]>) -> Self {
        let count_tracks = expanded_lane_counts.len();
        let mut row_starts = Vec::with_capacity(count_tracks);
        let mut row_counts = Vec::with_capacity(count_tracks);
        let mut rows = Vec::new();
        let mut track_progress = Vec::with_capacity(count_tracks);
        let mut track_y_units = Vec::with_capacity(count_tracks);
        let mut row_y_units = Vec::new();
        let mut row_h_units = Vec::new();
        let mut acc_rows = 0u32;
        let mut acc_units = 0.0f32;
        for (i, &lanes) in expanded_lane_counts.iter().enumerate() {
            row_starts.push(acc_rows);
            track_y_units.push(acc_units);
            if !visible.get(i).copied().unwrap_or(true) {
                row_counts.push(0);
                track_progress.push(0.0);
                continue;
            }
            let p = progress
                .and_then(|values| values.get(i).copied())
                .unwrap_or(1.0)
                .clamp(0.0, 1.0);
            track_progress.push(p);
            let count = 1 + lanes;
            row_counts.push(count);
            rows.push(ArRow::Track(i));
            row_y_units.push(acc_units);
            row_h_units.push(1.0);
            acc_units += 1.0;
            for sub in 0..lanes as usize {
                rows.push(ArRow::Automation(i, sub));
                row_y_units.push(acc_units);
                row_h_units.push(p);
                acc_units += p;
            }
            acc_rows += count;
        }
        Self {
            row_starts,
            row_counts,
            rows,
            total_rows: acc_rows,
            progress: track_progress,
            track_y_units,
            row_y_units,
            row_h_units,
            total_h_units: acc_units,
        }
    }

    /// 总行数（所有轨的主行 + 展开的自动化子行）。
    #[inline]
    pub fn total_rows(&self) -> usize {
        self.total_rows as usize
    }

    /// 音轨主行的行号。
    #[inline]
    pub fn track_row(&self, track: usize) -> usize {
        self.row_starts.get(track).copied().unwrap_or(0) as usize
    }

    /// 音轨占据的行数（主行 + 展开的 lane + 加号行）。
    #[inline]
    pub fn track_rows(&self, track: usize) -> usize {
        self.row_counts.get(track).copied().unwrap_or(1) as usize
    }

    /// 音轨展开的 lane 数（`track_rows - 1`，未展开时 0）。
    #[inline]
    pub fn lane_count(&self, track: usize) -> usize {
        self.row_counts
            .get(track)
            .copied()
            .map(|c| c.saturating_sub(1) as usize)
            .unwrap_or(0)
    }

    /// 音轨自动化子行的当前展开进度（0..=1）。隐藏/不存在返回 0。
    #[inline]
    pub fn expand_progress(&self, track: usize) -> f32 {
        self.progress.get(track).copied().unwrap_or(0.0)
    }

    /// 某行顶部 y（音乐坐标，未减 scroll_y）。
    #[inline]
    pub fn row_y(&self, row: usize, lane_height: f32) -> f32 {
        self.row_y_units
            .get(row)
            .copied()
            .unwrap_or(self.total_h_units)
            * lane_height
    }

    /// 某行高度（音乐坐标；自动化子行随展开进度缩放）。
    #[inline]
    pub fn row_height(&self, row: usize, lane_height: f32) -> f32 {
        self.row_h_units.get(row).copied().unwrap_or(0.0) * lane_height
    }

    /// 音轨的自动化子行 sub 的行号。
    #[inline]
    pub fn lane_row(&self, track: usize, sub: usize) -> usize {
        self.track_row(track) + 1 + sub
    }

    /// 行号 → 命中结果。越界行号返回 None。
    pub fn row_hit(&self, row: usize) -> Option<ArRow> {
        self.rows.get(row).copied()
    }

    fn row_at_music_y(&self, y: f32, lane_height: f32) -> Option<usize> {
        if y < 0.0 || lane_height <= 0.0 || self.total_h_units <= 0.0 {
            return None;
        }
        let y_units = y / lane_height;
        if y_units >= self.total_h_units {
            return None;
        }
        let idx = self.row_y_units.partition_point(|&top| top <= y_units);
        if idx == 0 {
            return None;
        }
        let mut row = idx - 1;
        while self.row_h_units.get(row).copied().unwrap_or(0.0) <= 0.0 {
            if row == 0 {
                return None;
            }
            row -= 1;
        }
        let top = self.row_y_units[row];
        let h = self.row_h_units[row];
        (y_units < top + h).then_some(row)
    }

    /// 音乐坐标 y（未减 scroll_y）→ 命中行。
    #[inline]
    pub fn hit_at_music_y(&self, y: f32, lane_height: f32) -> Option<ArRow> {
        self.row_at_music_y(y, lane_height)
            .and_then(|row| self.row_hit(row))
    }

    /// 把音乐坐标 y 换算为「等效均匀行号」（乘以 lane_height 还原原 y）。
    ///
    /// 供选框/擦除等以行号浮点持久化起点的交互使用：行高动画期间也能精确还原
    /// 像素位置；完全展开后与旧的 `y / lane_height` 一致。
    pub fn uniform_row_at_music_y(&self, y: f32, lane_height: f32) -> f32 {
        if lane_height <= 0.0 || y <= 0.0 {
            return 0.0;
        }
        let Some(row) = self.row_at_music_y(y, lane_height) else {
            return self.total_rows as f32 + (y - self.total_height(lane_height)) / lane_height;
        };
        row as f32 + (y - self.row_y(row, lane_height)) / lane_height
    }

    /// 音轨主行的音乐坐标 y（未减 scroll_y）。
    #[inline]
    pub fn track_y(&self, track: usize, lane_height: f32) -> f32 {
        self.track_y_units.get(track).copied().unwrap_or(0.0) * lane_height
    }

    /// 音轨的音乐坐标总高（主行 + 展开的子行）。
    #[inline]
    pub fn track_height(&self, track: usize, lane_height: f32) -> f32 {
        if self.row_counts.get(track).copied().unwrap_or(1) == 0 {
            return 0.0;
        }
        let lanes = self.lane_count(track) as f32;
        let p = self.progress.get(track).copied().unwrap_or(1.0);
        (1.0 + lanes * p) * lane_height
    }

    /// 全部音轨主行的音乐坐标 y（供 GPU shader 的 per-track 偏移表）。
    pub fn track_offsets(&self, lane_height: f32) -> Vec<f32> {
        self.track_y_units
            .iter()
            .zip(&self.row_counts)
            .map(
                |(&y, &count)| {
                    if count == 0 { -1.0e6 } else { y * lane_height }
                },
            )
            .collect()
    }

    /// 内容总高（音乐坐标）。
    #[inline]
    pub fn total_height(&self, lane_height: f32) -> f32 {
        self.total_h_units * lane_height
    }

    /// 与行高无关的逻辑行布局身份：包含行号、行数以及每行单位高度
    /// （展开动画期间行高非等比，身份会随之变化）。
    ///
    /// 等比行高缩放不改变该身份，可安全做纵向纹理重投影；折叠、重排、
    /// 展开进度变化都会改变它并让旧画面失效。
    pub fn layout_identity(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let mut mix = |v: u64| {
            h = (h ^ v).wrapping_mul(0x0000_0100_0000_01B3);
        };
        mix(self.total_rows as u64);
        for (y, height) in self.row_y_units.iter().zip(&self.row_h_units) {
            mix(y.to_bits() as u64);
            mix(height.to_bits() as u64);
        }
        for &count in &self.row_counts {
            mix(u64::from(count));
        }
        h
    }

    /// 可视行范围 [first, last)（含部分可见的行）。
    pub fn visible_row_range(
        &self,
        scroll_y: f32,
        height: f32,
        lane_height: f32,
    ) -> (usize, usize) {
        let total_rows = self.total_rows as usize;
        if total_rows == 0 || lane_height <= 0.0 || height <= 0.0 {
            return (0, 0);
        }
        let total_h = self.total_height(lane_height);
        let start = scroll_y.max(0.0).min(total_h);
        let end = (scroll_y + height).max(start).min(total_h);
        let first = self
            .row_at_music_y(start, lane_height)
            .unwrap_or(if start >= total_h { total_rows } else { 0 });
        let last = if end <= start {
            first
        } else {
            self.row_at_music_y((end - 0.01).max(start), lane_height)
                .map(|row| row + 1)
                .unwrap_or(total_rows)
        };
        (first.min(total_rows), last.min(total_rows))
    }

    /// 可视音轨范围 [first, last)：任一可见行所属的音轨（含部分可见）。
    pub fn visible_track_range(
        &self,
        scroll_y: f32,
        height: f32,
        lane_height: f32,
    ) -> (usize, usize) {
        let num_tracks = self.row_starts.len();
        if num_tracks == 0 || lane_height <= 0.0 || self.total_rows == 0 {
            return (0, 0);
        }
        let total_h = self.total_height(lane_height);
        if total_h <= 0.0 || height <= 0.0 {
            return (0, 0);
        }
        let y0 = scroll_y.max(0.0).min(total_h);
        let y1 = (scroll_y + height).min(total_h);
        let first_row = self.row_at_music_y(y0, lane_height).unwrap_or(0);
        let last_row = if y1 <= y0 {
            first_row
        } else {
            self.row_at_music_y((y1 - 0.01).max(y0), lane_height)
                .unwrap_or_else(|| self.total_rows.saturating_sub(1) as usize)
        };
        let first = self
            .row_hit(first_row)
            .and_then(ArRow::track_opt)
            .unwrap_or(0);
        let last = self
            .row_hit(last_row)
            .and_then(ArRow::track_opt)
            .map(|t| t + 1)
            .unwrap_or(num_tracks)
            .min(num_tracks);
        (first.min(last), last)
    }

    /// AR 音符层的稳定预取音轨范围：在可见音轨范围外按固定行跨度对齐扩展，
    /// 使垂直滚动在窗口内只改 uniforms、不重建整层音符实例。
    ///
    /// 窗口按 `span = ceil(viewport 高度 / 行高) + 1` 行对齐，宽度为 `3 * span`
    /// （不足时覆盖全部行）；可见范围始终被窗口包含。固定行高时 span 不随
    /// 亚行滚动变化，窗口只在跨过对齐边界时切换；额外一屏让新窗口在旧窗口
    /// 仍覆盖视口时就能预取完成并留在结果邮箱，等旧层失效立即接续。
    pub fn prefetch_track_range(
        &self,
        scroll_y: f32,
        height: f32,
        lane_height: f32,
    ) -> (usize, usize) {
        let total_rows = self.total_rows as usize;
        if total_rows == 0 || lane_height <= 0.0 || height <= 0.0 {
            return (0, 0);
        }
        let (first_row, last_row) = self.visible_row_range(scroll_y, height, lane_height);
        if first_row >= last_row || first_row >= total_rows {
            return self.visible_track_range(scroll_y, height, lane_height);
        }
        let span = ((height / lane_height).ceil() as usize + 1)
            .max(last_row - first_row)
            .max(1);
        let window_rows = span
            .saturating_mul(3)
            .min(total_rows)
            .max(last_row - first_row);
        let aligned_start = (first_row / span) * span;
        let max_start = total_rows.saturating_sub(window_rows);
        let start_row = aligned_start.min(max_start);
        let end_row = (start_row + window_rows).min(total_rows);
        let Some(first) = self.row_hit(start_row) else {
            return self.visible_track_range(scroll_y, height, lane_height);
        };
        let Some(last) = self.row_hit(end_row.saturating_sub(1)) else {
            return self.visible_track_range(scroll_y, height, lane_height);
        };
        let num_tracks = self.row_starts.len();
        let first_track = first.track().min(num_tracks.saturating_sub(1));
        let last_track = last.track().saturating_add(1).min(num_tracks);
        (first_track.min(last_track), last_track)
    }
}

impl ArRow {
    /// 所属音轨索引。
    #[inline]
    pub fn track(self) -> usize {
        match self {
            ArRow::Track(t) | ArRow::Automation(t, _) => t,
        }
    }

    /// 音轨行返回轨道下标（固定行已删，恒为 `Some`，保留 Option 以兼容调用方）。
    pub fn track_opt(self) -> Option<usize> {
        Some(self.track())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 3 轨：轨 0 未展开，轨 1 展开 2 条 lane，轨 2 展开 1 条 lane。
    /// 展开轨 = 1 主行 + lanes；行分布：row0=轨0主行, row1=轨1主行,
    ///         row2=轨1.lane0, row3=轨1.lane1, row4=轨2主行, row5=轨2.lane0
    fn layout() -> ArRowLayout {
        ArRowLayout::new([0, 2, 1])
    }

    #[test]
    fn totals_and_track_rows() {
        let l = layout();
        // 轨0=1行, 轨1=3行(主+lane0+lane1), 轨2=2行(主+lane0) → 共 6 行。
        assert_eq!(l.total_rows(), 6);
        assert_eq!(l.track_row(0), 0);
        assert_eq!(l.track_row(1), 1);
        assert_eq!(l.track_row(2), 4);
        assert_eq!(l.track_rows(0), 1);
        assert_eq!(l.track_rows(1), 3);
        assert_eq!(l.track_rows(2), 2);
        assert_eq!(l.lane_row(1, 0), 2);
        assert_eq!(l.lane_row(1, 1), 3);
        assert_eq!(l.lane_row(2, 0), 5);
        assert_eq!(l.lane_count(1), 2);
        assert_eq!(l.lane_count(0), 0);
    }

    #[test]
    fn row_hit_roundtrip() {
        let l = layout();
        assert_eq!(l.row_hit(0), Some(ArRow::Track(0)));
        assert_eq!(l.row_hit(1), Some(ArRow::Track(1)));
        assert_eq!(l.row_hit(2), Some(ArRow::Automation(1, 0)));
        assert_eq!(l.row_hit(3), Some(ArRow::Automation(1, 1)));
        assert_eq!(l.row_hit(4), Some(ArRow::Track(2)));
        assert_eq!(l.row_hit(5), Some(ArRow::Automation(2, 0)));
        assert_eq!(l.row_hit(6), None);
    }

    #[test]
    fn hit_at_music_y_uses_lane_height() {
        let l = layout();
        let lh = 40.0;
        assert_eq!(l.hit_at_music_y(0.0, lh), Some(ArRow::Track(0)));
        assert_eq!(l.hit_at_music_y(79.9, lh), Some(ArRow::Track(1)));
        assert_eq!(l.hit_at_music_y(80.0, lh), Some(ArRow::Automation(1, 0)));
        assert_eq!(l.hit_at_music_y(-1.0, lh), None);
        assert_eq!(l.hit_at_music_y(160.0, lh), Some(ArRow::Track(2)));
        assert_eq!(l.hit_at_music_y(200.0, lh), Some(ArRow::Automation(2, 0)));
        assert_eq!(l.hit_at_music_y(240.0, lh), None);
    }

    #[test]
    fn offsets_and_heights() {
        let l = layout();
        assert_eq!(l.track_offsets(40.0), vec![0.0, 40.0, 160.0]);
        assert_eq!(l.track_height(1, 40.0), 120.0);
        assert_eq!(l.total_height(40.0), 240.0);
    }

    #[test]
    fn visible_track_range_covers_partial_rows() {
        let l = layout();
        let lh = 40.0;
        // 视口 y ∈ [40, 120)：覆盖 row1..row3 → 轨 1（含 lane）。
        assert_eq!(l.visible_track_range(40.0, 80.0, lh), (1, 2));
        // 视口 y ∈ [0, 240]：全部。
        assert_eq!(l.visible_track_range(0.0, 240.0, lh), (0, 3));
        // 视口只盖住轨2主行 row4（y=[160,200)）→ 轨 2。
        assert_eq!(l.visible_track_range(160.0, 40.0, lh), (2, 3));
        // 空布局。
        let empty = ArRowLayout::new([]);
        assert_eq!(empty.visible_track_range(0.0, 100.0, lh), (0, 0));
    }

    #[test]
    fn progress_scales_only_child_rows() {
        let l = ArRowLayout::new_with_visible_and_progress(&[2, 0], &[true, true], &[0.5, 1.0]);
        let lh = 40.0;
        assert_eq!(l.row_y(0, lh), 0.0);
        assert_eq!(l.row_height(0, lh), 40.0);
        assert_eq!(l.row_y(1, lh), 40.0);
        assert_eq!(l.row_height(1, lh), 20.0);
        assert_eq!(l.row_y(2, lh), 60.0);
        assert_eq!(l.row_height(2, lh), 20.0);
        assert_eq!(l.track_y(1, lh), 80.0);
        assert_eq!(l.track_height(1, lh), 40.0);
        assert_eq!(l.total_height(lh), 120.0);
        assert_eq!(l.hit_at_music_y(79.9, lh), Some(ArRow::Automation(0, 1)));
        assert_eq!(l.hit_at_music_y(80.0, lh), Some(ArRow::Track(1)));
        assert_eq!(l.visible_row_range(0.0, 120.0, lh), (0, 4));
    }

    #[test]
    fn hidden_rows_are_skipped() {
        let l = ArRowLayout::new_with_visible(&[0, 0, 0], &[true, false, true]);
        assert_eq!(l.total_rows(), 2);
        assert_eq!(l.row_hit(0), Some(ArRow::Track(0)));
        assert_eq!(l.row_hit(1), Some(ArRow::Track(2)));
        assert_eq!(l.track_rows(1), 0);
        assert!(l.track_offsets(10.0)[1] < 0.0);
    }
    #[test]
    fn prefetch_track_range_is_stable_and_covers_visible_range() {
        let l = ArRowLayout::new([0u32; 40]);
        let lh = 40.0;
        let height = 200.0;
        let first_window = l.prefetch_track_range(0.0, height, lh);
        assert_eq!(first_window, (0, 18));
        // 一行内与跨若干行的垂直滚动，只要仍在同一预取窗口内，范围不变。
        for scroll in [0.0f32, 17.0, 79.0, 80.0, 159.0, 160.0, 239.0] {
            let (vis_first, vis_last) = l.visible_track_range(scroll, height, lh);
            let (pf_first, pf_last) = l.prefetch_track_range(scroll, height, lh);
            assert!(
                pf_first <= vis_first && pf_last >= vis_last,
                "scroll={scroll} visible=({vis_first},{vis_last}) prefetch=({pf_first},{pf_last})"
            );
            assert_eq!((pf_first, pf_last), first_window, "scroll={scroll}");
        }
        let scroll = 240.0;
        let (vis_first, vis_last) = l.visible_track_range(scroll, height, lh);
        let (pf_first, pf_last) = l.prefetch_track_range(scroll, height, lh);
        assert_eq!((pf_first, pf_last), (6, 24));
        assert!(pf_first <= vis_first && pf_last >= vis_last);

        let scroll = 40.0 * 40.0 - 200.0;
        let (vis_first, vis_last) = l.visible_track_range(scroll, height, lh);
        let (pf_first, pf_last) = l.prefetch_track_range(scroll, height, lh);
        assert_eq!(pf_last, 40);
        assert!(pf_first <= vis_first && pf_last >= vis_last);
    }

    #[test]
    fn layout_identity_is_stable_for_lane_height_but_changes_for_layout() {
        let expanded = ArRowLayout::new([1, 0]);
        let base = expanded.layout_identity();
        // 同一布局在不同 lane_height 下身份相同（方法不接收 lane_height）。
        assert_eq!(base, ArRowLayout::new([1, 0]).layout_identity());
        // 折叠/展开改变每轨行数。
        assert_ne!(base, ArRowLayout::new([0, 0]).layout_identity());
        // 行重排（展开的轨从 0 换到 1）改变行映射。
        assert_ne!(base, ArRowLayout::new([0, 1]).layout_identity());
        // 展开进度造成非等比行高，身份必须变化。
        let partial =
            ArRowLayout::new_with_visible_and_progress(&[1, 0], &[true, true], &[0.5, 1.0]);
        assert_ne!(base, partial.layout_identity());
    }

    #[test]
    fn prefetch_track_range_handles_expanded_automation_tracks() {
        let l = layout();
        let lh = 40.0;
        for scroll in [0.0f32, 40.0, 80.0, 120.0, 160.0, 200.0] {
            let (vis_first, vis_last) = l.visible_track_range(scroll, 80.0, lh);
            let (pf_first, pf_last) = l.prefetch_track_range(scroll, 80.0, lh);
            assert!(pf_first <= vis_first && pf_last >= vis_last);
        }
        assert_eq!(l.prefetch_track_range(0.0, 400.0, lh), (0, 3));
        assert_eq!(
            ArRowLayout::new([]).prefetch_track_range(0.0, 100.0, lh),
            (0, 0)
        );
    }
}
