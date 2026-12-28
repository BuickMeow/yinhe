//! AM 力度条的 LOD 摘要：按「时间块 × 力度层」保留二维视觉覆盖。
//!
//! 缩小后同一块宽 ≤ 2px，旧实现每块只留「gate 最长 + 最响」两个代表，
//! 同块内纵向可区分的多个力度层会无故消失（例如同 tick 力度 30/70/110）。
//! 摘要现在按每个块内实际出现的力度值分组，每组保留互不包含的 gate 区间代表：
//! - 圆点：同块同力度在屏幕上横向重叠（块宽 ≤ 2px），每个力度层保留代表即可；
//! - 横线：只合并/省略被已有区间覆盖的部分（包含关系），真实不重叠区间保留，
//!   中间可见空隙不会被最长音符填平；
//! - 代表音符始终携带真实 start/end/track/key，编辑命中仍回查原始音符。
//!
//! 档位复用 `pianoroll` 的 `SUMMARY_BLOCK_TICKS`；AM 使用更小的块宽阈值
//! （`VELOCITY_SUMMARY_MAX_PX = 2px`）。最细档 16 tick。

use std::collections::HashMap;

use rayon::prelude::*;
use yinhe_types::{MAX_KEY, NoteSource};

use crate::pianoroll::SUMMARY_BLOCK_TICKS;

type LineGroups = HashMap<(u16, u8), Vec<(u32, u32)>>;

/// AM 力度摘要的块宽阈值。比 PR 的 4px 更小：力度条是点状 marker，
/// 4px 一个点太稀；2px 能让缩小时保留更多可见音符。
pub const VELOCITY_SUMMARY_MAX_PX: f32 = 2.0;

/// 摘要中的一个块（按 tick 升序存放）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VelocityBlock {
    /// 代表音符的起点 tick。
    pub start_tick: u32,
    /// 代表音符的终点 tick（bar 长度 = end - start）。
    pub end_tick: u32,
    pub velocity: u8,
    pub track: u16,
    /// 代表音符的 key（256 键扩展音域）。
    pub key: u8,
}

/// 横线覆盖区间（按 轨道 × 力度 合并后的真实 gate 并集）。
///
/// 与圆点摘要分离：圆点按时间块筛选代表；横线始终保留完整覆盖并集，
/// 不再因为摘要只留代表而丢中间区间。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VelocityLine {
    pub start_tick: u32,
    pub end_tick: u32,
    pub velocity: u8,
    pub track: u16,
}

/// 力度条摘要：与 `SUMMARY_BLOCK_TICKS` 对齐的每档块列表。
///
/// 生产路径使用 [`VelocitySummary::build_window`] 只构建当前视口/档位，避免为
/// 1 亿音符保存全曲全档位的二维单元；`build` 保留给测试与离线全量基准。
pub struct VelocitySummary {
    levels: Vec<Vec<VelocityBlock>>,
    /// 当前摘要页内按轨道 × 力度合并的精确横线覆盖区间。
    lines: Vec<VelocityLine>,
    /// 视口摘要绑定的档位与可见 tick 范围（全量摘要为 None）。
    view: Option<ViewBinding>,
}

#[derive(Clone, Copy)]
struct ViewBinding {
    level: usize,
    tick_lo: u32,
    tick_hi: u32,
}

/// 视口摘要分页大小（摘要块数）。摘要按整页对齐构建并缓存，
/// 视口在页内滚动/缩放不再重建；跨页时后台只重建新页。
const MAX_VIEW_BLOCKS: u32 = 2048;

/// 一次力度摘要请求对应的档位与对齐后的可见页范围。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VelocityViewWindow {
    pub level: usize,
    /// 有效摘要块宽（与 SUMMARY_BLOCK_TICKS[level] 同档；极低 ppu 可能放大）。
    pub block_ticks: u32,
    /// 覆盖块范围 `[block_lo, block_hi)`，按 MAX_VIEW_BLOCKS 页对齐。
    pub block_lo: u32,
    pub block_hi: u32,
    /// 覆盖 tick 范围（含视口），用于摘要缓存键与覆盖校验。
    pub tick_lo: u32,
    pub tick_hi: u32,
}

impl VelocityViewWindow {
    /// 影响摘要内容的全部参数指纹（不含 ppu 细节：同档同页内缩放复用）。
    pub fn cache_key(&self) -> u64 {
        let mut h: u64 = 0x9e37_79b9_7f4a_7c15;
        for v in [
            self.level as u64,
            u64::from(self.block_ticks),
            u64::from(self.block_lo),
            u64::from(self.block_hi),
            u64::from(self.tick_lo),
            u64::from(self.tick_hi),
        ] {
            h = h.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(v);
        }
        h
    }
}

fn level_index_for_ppu(ppu: f32) -> Option<usize> {
    SUMMARY_BLOCK_TICKS
        .iter()
        .position(|&block| block as f32 * ppu <= VELOCITY_SUMMARY_MAX_PX)
}

/// 块内一个力度层的代表区间：只需保留最早起点与最远终点两个极值，
/// 遍历时直接维护，避免为互不包含区间保存中间集合（O(n²) 风险）。
#[derive(Default)]
struct VelocityGroup {
    velocity: u8,
    first: Option<Best>,
    last: Option<Best>,
}

/// 块内代表音符的临时记录。
#[derive(Clone, Copy, Default)]
struct Best {
    start: u32,
    end: u32,
    velocity: u8,
    track: u16,
    key: u8,
}

impl Best {
    fn to_block(self) -> VelocityBlock {
        VelocityBlock {
            start_tick: self.start,
            end_tick: self.end,
            velocity: self.velocity,
            track: self.track,
            key: self.key,
        }
    }

    /// 最早起点（同起点取更远终点）。
    fn earlier_than(self, other: Best) -> bool {
        (self.start, std::cmp::Reverse(self.end)) < (other.start, std::cmp::Reverse(other.end))
    }

    /// 最远终点（同终点取更早起点）。
    fn further_than(self, other: Best) -> bool {
        (self.end, std::cmp::Reverse(self.start)) > (other.end, std::cmp::Reverse(other.start))
    }

    fn same_as(self, other: Best) -> bool {
        self.start == other.start
            && self.end == other.end
            && self.track == other.track
            && self.key == other.key
    }
}

/// 构建单个档位；`block_range = Some((lo_block, hi_block, tick_lo, tick_hi))`
/// 时只扫描视口相交音符并沿用非空块列表。
fn build_level(
    midi: &dyn NoteSource,
    track_visible: &[bool],
    block_ticks: u32,
    block_base: u32,
    block_range: Option<(u32, u32, u32, u32)>,
    mut line_groups: Option<&mut LineGroups>,
) -> Vec<VelocityBlock> {
    let (nblocks, scan_lo, scan_hi) = match block_range {
        Some((lo, hi, tick_lo, tick_hi)) => (hi.saturating_sub(lo) as usize, tick_lo, tick_hi),
        None => {
            let total_ticks = midi
                .tick_length()
                .unwrap_or(0)
                .clamp(1, u64::from(u32::MAX)) as u32;
            ((total_ticks / block_ticks + 1) as usize, 0, u32::MAX)
        }
    };
    if nblocks == 0 {
        return Vec::new();
    }
    let mut blocks: Vec<Vec<VelocityGroup>> = (0..nblocks).map(|_| Vec::new()).collect();
    for key in 0u8..=MAX_KEY {
        let notes: Box<dyn Iterator<Item = yinhe_types::Note> + '_> =
            if scan_lo == 0 && scan_hi == u32::MAX {
                Box::new(midi.key_notes_all(key))
            } else {
                Box::new(
                    midi.key_notes_all_in_range(key, scan_lo, scan_hi)
                        .filter(move |n| n.end_tick > scan_lo && n.start_tick < scan_hi),
                )
            };
        for note in notes {
            if !track_visible
                .get(note.track as usize)
                .copied()
                .unwrap_or(true)
            {
                continue;
            }
            if let Some(groups) = line_groups.as_deref_mut() {
                let start = note.start_tick.max(scan_lo);
                let end = note.end_tick.min(scan_hi);
                if end > start {
                    groups
                        .entry((note.track, note.velocity))
                        .or_default()
                        .push((start, end));
                }
            }
            let note_block = note.start_tick / block_ticks;
            let idx = if block_range.is_some() {
                (note_block.clamp(block_base, block_base + nblocks as u32 - 1) - block_base)
                    as usize
            } else {
                note_block as usize
            };
            if idx >= nblocks {
                continue;
            }
            let groups = &mut blocks[idx];
            let pos = match groups.binary_search_by_key(&note.velocity, |g| g.velocity) {
                Ok(i) => i,
                Err(i) => {
                    groups.insert(
                        i,
                        VelocityGroup {
                            velocity: note.velocity,
                            ..Default::default()
                        },
                    );
                    i
                }
            };
            let cand = Best {
                start: note.start_tick,
                end: note.end_tick,
                velocity: note.velocity,
                track: note.track,
                key,
            };
            let group = &mut groups[pos];
            if group.first.is_none_or(|r| cand.earlier_than(r)) {
                group.first = Some(cand);
            }
            if group.last.is_none_or(|r| cand.further_than(r)) {
                group.last = Some(cand);
            }
        }
    }
    let mut out = Vec::new();
    for groups in &mut blocks {
        for group in groups {
            if let Some(first) = group.first {
                out.push(first.to_block());
                if let Some(last) = group.last
                    && !last.same_as(first)
                {
                    out.push(last.to_block());
                }
            }
        }
    }
    out.sort_unstable_by_key(|b| (b.start_tick, b.key, b.track, b.velocity, b.end_tick));
    out
}

fn merge_line_groups(groups: HashMap<(u16, u8), Vec<(u32, u32)>>) -> Vec<VelocityLine> {
    let mut lines = Vec::new();
    for ((track, velocity), mut ranges) in groups {
        if ranges.is_empty() {
            continue;
        }
        ranges.sort_unstable();
        let mut cur = ranges[0];
        for (s, e) in ranges.into_iter().skip(1) {
            if s <= cur.1 {
                cur.1 = cur.1.max(e);
            } else {
                if cur.1 > cur.0 {
                    lines.push(VelocityLine {
                        start_tick: cur.0,
                        end_tick: cur.1,
                        velocity,
                        track,
                    });
                }
                cur = (s, e);
            }
        }
        if cur.1 > cur.0 {
            lines.push(VelocityLine {
                start_tick: cur.0,
                end_tick: cur.1,
                velocity,
                track,
            });
        }
    }
    lines.sort_unstable_by_key(|l| (l.velocity, l.track, l.start_tick, l.end_tick));
    lines
}

fn collect_lines_full(midi: &dyn NoteSource, track_visible: &[bool]) -> Vec<VelocityLine> {
    let mut groups: LineGroups = HashMap::new();
    for key in 0u8..=MAX_KEY {
        for note in midi.key_notes_all(key) {
            if !track_visible
                .get(note.track as usize)
                .copied()
                .unwrap_or(true)
            {
                continue;
            }
            if note.end_tick > note.start_tick {
                groups
                    .entry((note.track, note.velocity))
                    .or_default()
                    .push((note.start_tick, note.end_tick));
            }
        }
    }
    merge_line_groups(groups)
}

impl VelocitySummary {
    /// 遍历全量音符构建所有档位。过滤规则与 `build_velocity_bars` 一致：
    /// track_visible 与 velocity > 1。
    ///
    /// 实现：每档一个并行任务，串行扫描 128 个 key 的音符，用两个普通数组
    /// 分别记录每块「gate 最长」和「velocity 最大」的代表；最后合并成
    /// 每块最多 2 条的稀疏列表并按 tick 排序。按共享档位列表并行，总墙钟约为单遍
    /// 扫描的时间。
    pub fn build(midi: &dyn NoteSource, track_visible: &[bool]) -> Self {
        let levels: Vec<Vec<VelocityBlock>> = SUMMARY_BLOCK_TICKS
            .par_iter()
            .map(|&block_ticks| build_level(midi, track_visible, block_ticks, 0, None, None))
            .collect();
        let lines = collect_lines_full(midi, track_visible);
        Self {
            levels,
            lines,
            view: None,
        }
    }

    /// 生产路径：只构建当前 ppu 档位 + 可见 tick 范围的摘要。
    ///
    /// 输出上限由可见块数 × 每块最多 252 个代表决定（典型视口 < 1MiB），
    /// 不再随全曲音符数/时间长度线性膨胀。长音符按交点归入可见首块且保留
    /// 真实 start/end，绘制仍由调用方按可见 tick 裁剪。
    /// 计算请求对应的档位与对齐页范围；ppu 过大（不触发摘要档）返回 None。
    pub fn view_window(ppu: f32, tick_lo: u32, tick_hi: u32) -> Option<VelocityViewWindow> {
        let level = level_index_for_ppu(ppu)?;
        let tick_lo = tick_lo.min(tick_hi.saturating_sub(1));
        let tick_hi = tick_hi.max(tick_lo.saturating_add(1));
        let base_block = SUMMARY_BLOCK_TICKS[level].max(1);
        let span = tick_hi.saturating_sub(tick_lo).max(1);
        // 极低 ppu 下同步放大有效块宽，保证单次摘要输出有确定上界。
        let effective_block = base_block.max(span.div_ceil(MAX_VIEW_BLOCKS));
        let first_block = tick_lo / effective_block;
        let last_block = tick_hi.saturating_sub(1) / effective_block;
        let block_lo = (first_block / MAX_VIEW_BLOCKS).saturating_mul(MAX_VIEW_BLOCKS);
        let block_hi = ((last_block / MAX_VIEW_BLOCKS) + 1)
            .saturating_mul(MAX_VIEW_BLOCKS)
            .max(block_lo.saturating_add(MAX_VIEW_BLOCKS));
        let cov_lo = block_lo.saturating_mul(effective_block);
        let cov_hi = block_hi
            .saturating_mul(effective_block)
            .max(cov_lo.saturating_add(1));
        Some(VelocityViewWindow {
            level,
            block_ticks: effective_block,
            block_lo,
            block_hi,
            tick_lo: cov_lo,
            tick_hi: cov_hi,
        })
    }

    #[cfg(test)]
    fn build_view(
        midi: &dyn NoteSource,
        track_visible: &[bool],
        ppu: f32,
        tick_lo: u32,
        tick_hi: u32,
    ) -> Self {
        let Some(window) = Self::view_window(ppu, tick_lo, tick_hi) else {
            return Self {
                levels: (0..SUMMARY_BLOCK_TICKS.len()).map(|_| Vec::new()).collect(),
                lines: Vec::new(),
                view: None,
            };
        };
        Self::build_window(midi, track_visible, window)
    }

    /// 按已对齐的请求窗口构建摘要（后台任务使用，快照直接携带该 window）。
    pub fn build_window(
        midi: &dyn NoteSource,
        track_visible: &[bool],
        window: VelocityViewWindow,
    ) -> Self {
        let mut levels: Vec<Vec<VelocityBlock>> =
            (0..SUMMARY_BLOCK_TICKS.len()).map(|_| Vec::new()).collect();
        let mut line_groups: LineGroups = HashMap::new();
        levels[window.level] = build_level(
            midi,
            track_visible,
            window.block_ticks,
            window.block_lo,
            Some((
                window.block_lo,
                window.block_hi,
                window.tick_lo,
                window.tick_hi,
            )),
            Some(&mut line_groups),
        );
        let lines = merge_line_groups(line_groups);
        Self {
            levels,
            lines,
            view: Some(ViewBinding {
                level: window.level,
                tick_lo: window.tick_lo,
                tick_hi: window.tick_hi,
            }),
        }
    }

    /// 当前摘要页的精确横线覆盖并集（按轨道 × 力度分组）。
    pub fn lines(&self) -> &[VelocityLine] {
        &self.lines
    }

    /// 按 ppu 选档（块宽 ≤ `VELOCITY_SUMMARY_MAX_PX` 的最大档；未构建的档
    /// 返回 None，由调用方向更细档/原始路径回退）。
    pub fn level_for_ppu(&self, ppu: f32) -> Option<usize> {
        let best = level_index_for_ppu(ppu)?;
        if let Some(view) = self.view {
            return (view.level == best).then_some(best);
        }
        (best..self.levels.len()).find(|&level| !self.levels[level].is_empty())
    }

    /// 视口摘要版选档：除 ppu 档位外还要求 summary 覆盖当前可见 tick 范围；
    /// 不覆盖时返回 None，由渲染走原始音符路径等待后台重建。
    pub fn level_for_view(&self, ppu: f32, tick_lo: f64, tick_hi: f64) -> Option<usize> {
        let level = self.level_for_ppu(ppu)?;
        if let Some(view) = self.view {
            let lo = tick_lo.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
            let hi = tick_hi.max(0.0).ceil().min(f64::from(u32::MAX)) as u32;
            if view.tick_lo > lo || view.tick_hi < hi {
                return None;
            }
        }
        Some(level)
    }

    /// 渲染用选档：优先精确档位；后台换档/换页尚未完成时，若旧摘要
    /// 与当前视口仍有 tick 重叠，则暂用最近的已构建档位，避免缩放瞬间
    /// 力度层整层消失（视觉上闪一下）。
    pub fn level_for_view_or_fallback(
        &self,
        ppu: f32,
        tick_lo: f64,
        tick_hi: f64,
    ) -> Option<usize> {
        if let Some(level) = self.level_for_view(ppu, tick_lo, tick_hi) {
            return Some(level);
        }
        let target = level_index_for_ppu(ppu)?;
        let lo = tick_lo.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
        let hi = tick_hi.max(0.0).ceil().min(f64::from(u32::MAX)) as u32;
        if let Some(view) = self.view
            && (view.tick_hi <= lo || view.tick_lo >= hi)
        {
            return None;
        }
        self.levels
            .iter()
            .enumerate()
            .filter(|(_, level)| !level.is_empty())
            .min_by_key(|&(level, _)| level.abs_diff(target))
            .map(|(level, _)| level)
    }

    pub fn level(&self, level: usize) -> &[VelocityBlock] {
        self.levels.get(level).map(Vec::as_slice).unwrap_or(&[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::{Note, NoteBucket, NoteSource};

    /// 全部音符放 key 60（力度条摘要不分 key）。
    struct MockSource {
        notes: NoteBucket,
    }

    impl NoteSource for MockSource {
        fn key_notes(&self, key: u8) -> &NoteBucket {
            if key == 60 {
                &self.notes
            } else {
                static EMPTY: std::sync::LazyLock<NoteBucket> =
                    std::sync::LazyLock::new(NoteBucket::default);
                &EMPTY
            }
        }

        fn duration(&self) -> f64 {
            10.0
        }

        fn tick_length(&self) -> Option<u64> {
            Some(100_000)
        }
    }

    fn make(tick: u32, vel: u8, track: u16) -> Note {
        Note {
            id: 0,
            start_tick: tick,
            end_tick: tick + 10,
            velocity: vel,
            track,
        }
    }

    fn make_gate(tick: u32, gate: u32, vel: u8, track: u16) -> Note {
        Note {
            id: 0,
            start_tick: tick,
            end_tick: tick + gate,
            velocity: vel,
            track,
        }
    }

    fn build(notes: Vec<Note>) -> VelocitySummary {
        let mut notes = notes;
        notes.sort_by_key(|n| n.start_tick);
        VelocitySummary::build(
            &MockSource {
                notes: NoteBucket::from_sorted(notes),
            },
            &[true; 4],
        )
    }

    /// 不同力度层即使在同一时间块也各自保留（二维覆盖），
    /// 代表音符的真实区间和 key 都要保留。
    #[test]
    fn blocks_keep_each_velocity_layer_with_real_gate() {
        let s = build(vec![
            make(0, 50, 0),
            make(100, 90, 1), // 同一 block 内（ppu=0.005 → block=256），不同力度层
            make(300, 70, 2), // 下一块
        ]);
        let level = s.level_for_ppu(0.005).expect("应触发摘要档");
        let blocks = s.level(level);
        assert_eq!(SUMMARY_BLOCK_TICKS[level], 256);
        assert_eq!(blocks.len(), 3, "同块两个力度层 + 下一块一层");
        assert_eq!((blocks[0].start_tick, blocks[0].end_tick), (0, 10));
        assert_eq!(blocks[0].velocity, 50);
        assert_eq!((blocks[1].start_tick, blocks[1].end_tick), (100, 110));
        assert_eq!(blocks[1].velocity, 90);
        assert_eq!(blocks[1].track, 1);
        assert_eq!(blocks[2].velocity, 70);
        assert_eq!((blocks[2].start_tick, blocks[2].end_tick), (300, 310));
        assert_eq!(blocks[2].key, 60);
    }

    /// 同一块内“最长”和“最响”不是同一个音符时，两条都保留：
    /// 长音符提供 gate 信息，短强音不会被吞。
    #[test]
    fn longest_and_loudest_both_kept() {
        let s = build(vec![
            make_gate(10, 5, 120, 0),  // 短强音
            make_gate(20, 200, 40, 1), // 长弱音
        ]);
        let level = s.level_for_ppu(0.005).expect("摘要档");
        let blocks = s.level(level);
        assert_eq!(blocks.len(), 2, "最长和最响是不同音符，应输出两条");
        assert_eq!((blocks[0].start_tick, blocks[0].end_tick), (10, 15));
        assert_eq!(blocks[0].velocity, 120);
        assert_eq!(blocks[0].track, 0);
        assert_eq!((blocks[1].start_tick, blocks[1].end_tick), (20, 220));
        assert_eq!(blocks[1].velocity, 40);
        assert_eq!(blocks[1].track, 1);
    }

    /// 回归：同 tick、力度 30/70/110（30 最长），缩放时三行可区分就不能只留一条。
    #[test]
    fn same_tick_three_velocity_layers_all_kept() {
        let s = build(vec![
            make_gate(100, 960, 30, 0),
            make_gate(100, 480, 70, 0),
            make_gate(100, 120, 110, 0),
        ]);
        let level = s.level_for_ppu(0.005).expect("应触发摘要档");
        let blocks = s.level(level);
        let mut velocities: Vec<u8> = blocks.iter().map(|b| b.velocity).collect();
        velocities.sort_unstable();
        assert_eq!(velocities, vec![30, 70, 110], "三个力度层都必须保留");
        let longest = blocks.iter().find(|b| b.velocity == 30).unwrap();
        assert_eq!(longest.end_tick - longest.start_tick, 960, "保留真实 gate");
    }

    /// 同力度不同 gate 的不重叠区间必须都保留，不能合并填平中间空隙；
    /// 被完整包含的区间可省略（视觉无新增覆盖）。
    #[test]
    fn same_velocity_disjoint_gates_keep_gap() {
        let s = build(vec![
            make_gate(10, 20, 80, 0),
            make_gate(80, 20, 80, 0), // 同 block（256），同力度，中间留 50 tick 空隙
        ]);
        let level = s.level_for_ppu(0.005).expect("应触发摘要档");
        let blocks = s.level(level);
        assert_eq!(blocks.len(), 2, "不重叠的两段横线都保留");
        assert_eq!((blocks[0].start_tick, blocks[0].end_tick), (10, 30));
        assert_eq!((blocks[1].start_tick, blocks[1].end_tick), (80, 100));
        assert!(
            blocks[1].start_tick > blocks[0].end_tick,
            "中间空隙不被填平"
        );

        let contained = build(vec![
            make_gate(10, 100, 80, 0),
            make_gate(40, 10, 80, 1), // 完全包含在上一段内
        ]);
        let level = contained.level_for_ppu(0.005).expect("应触发摘要档");
        assert_eq!(
            contained.level(level).len(),
            1,
            "被完整覆盖的区间不重复绘制"
        );
    }

    /// velocity 1 也保留；只剩隐藏轨道时才没有可用档位。
    #[test]
    fn filters_hidden_tracks_but_keeps_velocity_one() {
        let mut notes = vec![make(0, 1, 0), make(0, 60, 1)];
        notes.sort_by_key(|n| n.start_tick);
        let s = VelocitySummary::build(
            &MockSource {
                notes: NoteBucket::from_sorted(notes.clone()),
            },
            &[true, false],
        );
        let level = s.level_for_ppu(0.003).expect("可见轨道 vel=1 应有摘要");
        assert_eq!(s.level(level).len(), 1);
        assert_eq!(s.level(level)[0].velocity, 1);
        // 轨道可见时两条都在（vel=1 不再被过滤）。
        let s = VelocitySummary::build(
            &MockSource {
                notes: NoteBucket::from_sorted(notes),
            },
            &[true, true],
        );
        let level = s.level_for_ppu(0.003).expect("轨道可见时应有摘要");
        let mut velocities: Vec<u8> = s.level(level).iter().map(|b| b.velocity).collect();
        velocities.sort_unstable();
        assert_eq!(velocities, vec![1, 60]);
    }

    /// 全曲视图 ppu 很小时能选到档位；最细 16 档覆盖到 ppu=0.125。
    #[test]
    fn level_selected_for_small_ppu() {
        let s = build(vec![make(0, 100, 0)]);
        assert!(s.level_for_ppu(2.0e-3).is_some());
        assert!(s.level_for_ppu(0.1).is_some(), "16 档区间仍走摘要");
        assert!(s.level_for_ppu(1.0).is_none(), "16 块 > 2px 回原始路径");
    }

    /// 视口摘要只保留单档可见窗口，输出不随全曲长度/音符密度增长。
    #[test]
    fn view_summary_is_scoped_to_level_and_visible_range() {
        let mut notes = Vec::new();
        for i in 0..2000u32 {
            notes.push(make_gate(i * 10, 20, 50 + (i % 5) as u8, 0));
        }
        notes.sort_by_key(|n| n.start_tick);
        let src = MockSource {
            notes: NoteBucket::from_sorted(notes),
        };
        // ppu=0.001 命中 1024 tick 档；请求按 2048 块整页对齐。
        let window = VelocitySummary::view_window(0.001, 5_000, 15_000).expect("摘要档");
        assert_eq!(window.level, 1);
        assert_eq!(window.block_ticks, 1024);
        assert_eq!(window.block_lo, 0);
        assert_eq!(window.block_hi, 2048);
        assert_eq!(window.tick_hi, 2048 * 1024);
        let s = VelocitySummary::build_view(&src, &[true; 4], 0.001, 5_000, 15_000);
        assert_eq!(s.level_for_view(0.001, 5_000.0, 15_000.0), Some(1));
        // 同页内滚动/缩放（同档）仍复用同一摘要。
        assert_eq!(s.level_for_view(0.001, 10_000.0, 20_000.0), Some(1));
        let s2 = VelocitySummary::build_view(&src, &[true; 4], 0.001, 10_000, 20_000);
        assert_eq!(
            VelocitySummary::view_window(0.001, 5_000, 15_000)
                .unwrap()
                .cache_key(),
            VelocitySummary::view_window(0.001, 10_000, 20_000)
                .unwrap()
                .cache_key(),
            "同页同档请求键一致，不触发后台重建"
        );
        assert_eq!(s2.level(1).len(), s.level(1).len());
        assert!(
            s.level_for_view(0.001, 0.0, 2_097_153.0).is_none(),
            "超出已构建页覆盖范围必须回退/重建"
        );
        assert!(
            s.level(1)
                .iter()
                .all(|b| b.end_tick > window.tick_lo && b.start_tick < window.tick_hi),
            "摘要只含覆盖页内相交代表"
        );
        assert!(s.level(0).is_empty() && s.level(2).is_empty());
        // 换档/换页后台重建期间：同覆盖范围内仍用旧档位兜底，不整层消失。
        assert!(s.level_for_view(0.01, 5_000.0, 15_000.0).is_none());
        assert_eq!(
            s.level_for_view_or_fallback(0.01, 5_000.0, 15_000.0),
            Some(1),
            "缩放跨档但旧摘要仍覆盖视口时继续绘制旧档"
        );
        assert_eq!(
            s.level_for_view_or_fallback(0.01, 3_000_000.0, 3_100_000.0),
            None,
            "视口完全离开旧摘要页时不使用无重叠旧摘要"
        );
    }

    /// 横线覆盖独立于圆点摘要：中间衔接音符被摘要省略时，横线并集仍完整。
    #[test]
    fn lines_keep_union_while_dots_drop_middle_representatives() {
        let notes = vec![
            make_gate(10, 20, 80, 0), // A 10..30
            make_gate(20, 40, 80, 0), // B 20..60 连接 A/C
            make_gate(50, 30, 80, 0), // C 50..80
        ];
        let s = build(notes);
        let lines = s.lines();
        assert_eq!(lines.len(), 1, "同轨同力度连续覆盖合并为一段: {lines:?}");
        assert_eq!((lines[0].start_tick, lines[0].end_tick), (10, 80));
        assert_eq!((lines[0].track, lines[0].velocity), (0, 80));

        // 不同力度与轨道仍独立保留。
        let mixed = build(vec![
            make_gate(10, 20, 80, 0),
            make_gate(10, 20, 40, 0),
            make_gate(10, 20, 80, 1),
        ]);
        assert_eq!(mixed.lines().len(), 3);
    }

    /// 当前摘要页的横线覆盖精确到页范围并保留真实并集；视口摘要构建也带出横线。
    #[test]
    fn view_summary_builds_exact_line_coverage_for_page() {
        let notes = vec![
            make_gate(100, 20, 80, 0),
            make_gate(110, 40, 80, 0),
            make_gate(300, 10, 80, 0),
        ];
        let mut notes = notes;
        notes.sort_by_key(|n| n.start_tick);
        let src = MockSource {
            notes: NoteBucket::from_sorted(notes),
        };
        let s = VelocitySummary::build_view(&src, &[true; 4], 0.001, 5_000, 15_000);
        let lines = s.lines();
        assert_eq!(
            lines
                .iter()
                .filter(|l| l.track == 0 && l.velocity == 80)
                .map(|l| (l.start_tick, l.end_tick))
                .collect::<Vec<_>>(),
            vec![(100, 150), (300, 310)]
        );
    }

    /// 稀疏二维覆盖摘要基准（默认 1M，可用 `YINHE_VELOCITY_BENCH_NOTES` 放大）。
    ///
    /// 运行：
    /// `cargo test -p yinhe-wgpu --release velocity_summary_bench -- --ignored --nocapture`
    /// 1 亿音符：
    /// `YINHE_VELOCITY_BENCH_NOTES=100000000 cargo test -p yinhe-wgpu --release velocity_summary_bench -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn velocity_summary_bench() {
        struct MultiSource {
            buckets: Vec<NoteBucket>,
            total_ticks: u64,
        }
        impl NoteSource for MultiSource {
            fn key_notes(&self, key: u8) -> &NoteBucket {
                self.buckets.get(key as usize).unwrap_or_else(|| {
                    static EMPTY: std::sync::LazyLock<NoteBucket> =
                        std::sync::LazyLock::new(NoteBucket::default);
                    &EMPTY
                })
            }
            fn duration(&self) -> f64 {
                1000.0
            }
            fn tick_length(&self) -> Option<u64> {
                Some(self.total_ticks)
            }
        }
        let total_ticks = 10_000_000u64;
        let total_notes = std::env::var("YINHE_VELOCITY_BENCH_NOTES")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(1_000_000)
            .max(128);
        let notes_per_key = (total_notes / 128).max(1);
        let mut buckets = Vec::with_capacity(128);
        for key in 0..128u16 {
            let mut notes = Vec::with_capacity(notes_per_key);
            for i in 0..notes_per_key {
                let tick = (((i as u64) * total_ticks) / notes_per_key as u64) as u32;
                let velocity = 1 + ((i * 37 + key as usize * 11) % 127) as u8;
                let gate = 10 + ((i * 13 + key as usize) % 480) as u32;
                notes.push(Note {
                    id: 0,
                    start_tick: tick,
                    end_tick: tick.saturating_add(gate),
                    velocity,
                    track: key % 8,
                });
            }
            buckets.push(NoteBucket::from_sorted(notes));
        }
        let src = MultiSource {
            buckets,
            total_ticks,
        };
        // 生产路径：当前屏宽约 1000px、ppu=0.001 命中 1024 tick 档，
        // 只构建可见 1,000,000 tick 窗口（不再全曲全档位）。
        let ppu = 0.001f32;
        let view_span = (1000.0 / ppu).max(1.0) as u32;
        let t0 = std::time::Instant::now();
        let summary =
            VelocitySummary::build_view(&src, &[true; 8], ppu, 1_000_000, 1_000_000 + view_span);
        let ms = t0.elapsed().as_secs_f64() * 1e3;
        let total_cells: usize = summary.levels.iter().map(Vec::len).sum();
        for (level, &block_ticks) in SUMMARY_BLOCK_TICKS.iter().enumerate() {
            println!(
                "block={block_ticks:>4} cells={:>8}",
                summary.level(level).len()
            );
        }
        let line_count = summary.lines().len();
        let output_bytes = total_cells * std::mem::size_of::<VelocityBlock>()
            + std::mem::size_of_val(summary.lines());
        println!(
            "notes≈{} build={ms:.1}ms cells_total={} lines={} output_bytes≈{:.1}MiB",
            128 * notes_per_key,
            total_cells,
            line_count,
            output_bytes as f64 / (1024.0 * 1024.0)
        );
        assert!(total_cells > 0);
    }
}
