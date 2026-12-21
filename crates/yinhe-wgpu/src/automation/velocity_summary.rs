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

/// 块内一个力度层的代表区间（互不包含的真实 gate 区间）。
#[derive(Default)]
struct VelocityGroup {
    velocity: u8,
    reps: Vec<Best>,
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
                // 每个块按力度升序保存非空力度组；块内互不包含的 gate 区间。
                let mut blocks: Vec<Vec<VelocityGroup>> =
                    (0..nblocks).map(|_| Vec::new()).collect();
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
                        let groups = &mut blocks[idx];
                        let pos = match groups.binary_search_by_key(&note.velocity, |g| g.velocity)
                        {
                            Ok(i) => i,
                            Err(i) => {
                                groups.insert(
                                    i,
                                    VelocityGroup {
                                        velocity: note.velocity,
                                        reps: Vec::new(),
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
                        let reps = &mut groups[pos].reps;
                        // 已有区间完整覆盖候选（含完全相同）→ 视觉无新增，省略。
                        if reps
                            .iter()
                            .any(|r| r.start <= cand.start && r.end >= cand.end)
                        {
                            continue;
                        }
                        // 候选完整覆盖已有区间 → 只保留更长的完整 gate 覆盖；
                        // 部分重叠/不重叠区间都保留，不填平中间真实空隙。
                        reps.retain(|r| !(cand.start <= r.start && cand.end >= r.end));
                        reps.push(cand);
                    }
                }
                let mut out = Vec::new();
                for groups in &mut blocks {
                    for group in groups {
                        // 一个块宽 ≤2px；同力度层只保留「最早起点」与「最远终点」
                        // 两个极值代表即可覆盖可见轮廓，中间被夹住的区间是视觉冗余。
                        if group.reps.len() > 2 {
                            let first = *group
                                .reps
                                .iter()
                                .min_by_key(|r| (r.start, std::cmp::Reverse(r.end)))
                                .expect("len > 2");
                            let last = *group
                                .reps
                                .iter()
                                .max_by_key(|r| (r.end, std::cmp::Reverse(r.start)))
                                .expect("len > 2");
                            group.reps.clear();
                            group.reps.push(first);
                            if last.start != first.start
                                || last.end != first.end
                                || last.track != first.track
                                || last.key != first.key
                            {
                                group.reps.push(last);
                            }
                        }
                        for rep in &group.reps {
                            out.push(rep.to_block());
                        }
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
                let velocity = 2 + ((i * 37 + key as usize * 11) % 126) as u8;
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
        let t0 = std::time::Instant::now();
        let summary = VelocitySummary::build(&src, &[true; 8]);
        let ms = t0.elapsed().as_secs_f64() * 1e3;
        let mut total_cells = 0usize;
        for (level, &block_ticks) in SUMMARY_BLOCK_TICKS.iter().enumerate() {
            let cells = summary.level(level).len();
            total_cells += cells;
            let nblocks = (total_ticks as usize / block_ticks as usize) + 1;
            println!("block={block_ticks:>4} blocks={nblocks:>7} cells={cells:>8}");
        }
        println!(
            "notes≈{} build={ms:.1}ms cells_total={} output_bytes≈{:.1}MiB",
            128 * notes_per_key,
            total_cells,
            (total_cells * std::mem::size_of::<VelocityBlock>()) as f64 / (1024.0 * 1024.0)
        );
        assert!(total_cells > 0);
    }
}
