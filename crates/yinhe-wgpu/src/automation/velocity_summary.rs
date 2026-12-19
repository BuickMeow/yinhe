//! AM 力度条的 LOD 摘要：按 tick 块聚合「块内 gate 最长 + velocity 最大」两个代表。
//!
//! 缩小时同一条像素列有海量力度条，逐音符构建（读 + 全局排序 + 去重）会到
//! 数百 ms/帧（ReptilianDarkRitual 全曲 1.6s/帧、常规滚动视口 434ms/帧）。
//! 摘要把数据量压到「块数 × 最多 2 个代表」：缩小时直接从摘要切片生成 bar。
//!
//! 为什么不是每块只留一个「gate 最长」：短而响的主音符会被长而轻的伴奏吞掉，
//! 全曲视图下每块只显示一个长音，主要音符会整块消失。保留「最长 + 最响」两个
//! 代表后，长音的 gate 信息和响音符都还在；两个代表是同一音符时只输出一条。
//!
//! 档位复用 `pianoroll` 的 `SUMMARY_BLOCK_TICKS`；AM 使用更小的块宽阈值
//! （`VELOCITY_SUMMARY_MAX_PX = 2px`），缩小时点的密度更接近力度区需求。
//! 最细档 16 tick（更细档段数会趋近音符数，已移除）。

use rayon::prelude::*;
use yinhe_types::{MAX_KEY, NoteSource};

use crate::pianoroll::SUMMARY_BLOCK_TICKS;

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

/// 力度条摘要：与 `SUMMARY_BLOCK_TICKS` 对齐的每档块列表。
pub struct VelocitySummary {
    levels: Vec<Vec<VelocityBlock>>,
}

/// 块内代表音符的临时记录。
#[derive(Clone, Copy, Default)]
struct Best {
    start: u32,
    end: u32,
    velocity: u8,
    track: u16,
    key: u8,
    used: bool,
}

impl Best {
    fn gate(&self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    /// gate 最长优先；gate 相同取 velocity 大者，再取 track 大者。
    fn better_longest_than(&self, other: &Self) -> bool {
        if !other.used {
            return true;
        }
        (self.gate(), self.velocity, self.track) > (other.gate(), other.velocity, other.track)
    }

    /// velocity 最大优先；velocity 相同取 gate 长，再取 track 大者。
    fn better_loudest_than(&self, other: &Self) -> bool {
        if !other.used {
            return true;
        }
        (self.velocity, self.gate(), self.track) > (other.velocity, other.gate(), other.track)
    }

    fn same_note(&self, other: &Self) -> bool {
        self.start == other.start
            && self.end == other.end
            && self.velocity == other.velocity
            && self.track == other.track
            && self.key == other.key
    }

    fn to_block(self) -> VelocityBlock {
        VelocityBlock {
            start_tick: self.start,
            end_tick: self.end,
            velocity: self.velocity,
            track: self.track,
            key: self.key,
        }
    }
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
        let total_ticks = midi
            .tick_length()
            .unwrap_or(0)
            .clamp(1, u64::from(u32::MAX)) as u32;
        let levels: Vec<Vec<VelocityBlock>> = SUMMARY_BLOCK_TICKS
            .par_iter()
            .map(|&block_ticks| {
                let nblocks = (total_ticks / block_ticks + 1) as usize;
                let mut longest = vec![Best::default(); nblocks];
                let mut loudest = vec![Best::default(); nblocks];
                for key in 0u8..=MAX_KEY {
                    for note in midi.key_notes(key).iter() {
                        if note.velocity <= 1 {
                            continue;
                        }
                        if !track_visible
                            .get(note.track as usize)
                            .copied()
                            .unwrap_or(true)
                        {
                            continue;
                        }
                        let idx = (note.start_tick / block_ticks) as usize;
                        let cand = Best {
                            start: note.start_tick,
                            end: note.end_tick,
                            velocity: note.velocity,
                            track: note.track,
                            key,
                            used: true,
                        };
                        if cand.better_longest_than(&longest[idx]) {
                            longest[idx] = cand;
                        }
                        if cand.better_loudest_than(&loudest[idx]) {
                            loudest[idx] = cand;
                        }
                    }
                }
                let mut out = Vec::new();
                for i in 0..nblocks {
                    let long = longest[i];
                    if long.used {
                        out.push(long.to_block());
                    }
                    let loud = loudest[i];
                    if loud.used && !long.same_note(&loud) {
                        out.push(loud.to_block());
                    }
                }
                out.sort_unstable_by_key(|b| {
                    (b.start_tick, b.key, b.track, b.velocity, b.end_tick)
                });
                out
            })
            .collect();
        Self { levels }
    }

    /// 按 ppu 选档（块宽 ≤ `VELOCITY_SUMMARY_MAX_PX` 的最大档；未构建的档
    /// 返回 None，由调用方向更细档/原始路径回退）。
    pub fn level_for_ppu(&self, ppu: f32) -> Option<usize> {
        let best = SUMMARY_BLOCK_TICKS
            .iter()
            .position(|&block| block as f32 * ppu <= VELOCITY_SUMMARY_MAX_PX)?;
        (best..self.levels.len()).find(|&level| !self.levels[level].is_empty())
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

    /// 每块保留 gate 最长代表（gate 相同取 velocity 大者）；
    /// 代表音符的真实区间和 key 都要保留。
    #[test]
    fn blocks_take_longest_note_with_real_gate() {
        let s = build(vec![
            make(0, 50, 0),
            make(100, 90, 1), // 同一 block 内（ppu=0.005 → block=256），同 gate 取 vel 大者
            make(300, 70, 2), // 下一块
        ]);
        let level = s.level_for_ppu(0.005).expect("应触发摘要档");
        let blocks = s.level(level);
        assert_eq!(SUMMARY_BLOCK_TICKS[level], 256);
        assert_eq!(blocks.len(), 2);
        // 代表音符是 tick=100 的那个（gate 同为 10，velocity 更大）。
        assert_eq!((blocks[0].start_tick, blocks[0].end_tick), (100, 110));
        assert_eq!(blocks[0].velocity, 90);
        assert_eq!(blocks[0].track, 1);
        assert_eq!(blocks[0].key, 60);
        // 第二块的代表音符不从块边界开始，而是音符真实起点。
        assert_eq!((blocks[1].start_tick, blocks[1].end_tick), (300, 310));
        assert_eq!(blocks[1].velocity, 70);
        assert_eq!(blocks[1].key, 60);
        assert!(
            blocks[0].start_tick < blocks[1].start_tick,
            "输出按 tick 升序"
        );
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

    /// velocity ≤ 1 与隐藏轨道不参与摘要（与渲染过滤一致）→ 无可用档位。
    #[test]
    fn filters_muted_velocity_and_hidden_tracks() {
        let mut notes = vec![make(0, 1, 0), make(0, 60, 1)];
        notes.sort_by_key(|n| n.start_tick);
        let s = VelocitySummary::build(
            &MockSource {
                notes: NoteBucket::from_sorted(notes),
            },
            &[true, false],
        );
        assert!(
            s.level_for_ppu(0.003).is_none(),
            "全部被过滤时没有任何档位可用"
        );
        // 对照：轨道可见时同一批数据有摘要。
        let mut notes = vec![make(0, 1, 0), make(0, 60, 1)];
        notes.sort_by_key(|n| n.start_tick);
        let s = VelocitySummary::build(
            &MockSource {
                notes: NoteBucket::from_sorted(notes),
            },
            &[true, true],
        );
        let level = s.level_for_ppu(0.003).expect("轨道可见时应有摘要");
        assert_eq!(s.level(level).len(), 1);
        assert_eq!(s.level(level)[0].velocity, 60);
    }

    /// 全曲视图 ppu 很小时能选到档位；最细 16 档覆盖到 ppu=0.125。
    #[test]
    fn level_selected_for_small_ppu() {
        let s = build(vec![make(0, 100, 0)]);
        assert!(s.level_for_ppu(2.0e-3).is_some());
        assert!(s.level_for_ppu(0.1).is_some(), "16 档区间仍走摘要");
        assert!(s.level_for_ppu(1.0).is_none(), "16 块 > 2px 回原始路径");
    }
}
