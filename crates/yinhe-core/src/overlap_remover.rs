//! 全局音符去重（Overlap Remover，OR）共享算法。
//!
//! 输入必须按 `start_tick` 非降序且属于同一音高（key 桶）。算法按分组
//! 维护流式状态，输出对每个原始音符的决策（保留 / 删除 / 修改）以及
//! `TrimToNext` 产生的尾部延续片段（`AddSegment`），不复制全曲音符。
//!
//! 四种模式：
//! - `ExactDuplicate`：同组内起止/力度完全相同的音符只留一个；
//! - `RemoveCovered`：删除完全被同组其它音符覆盖的内部音符；
//! - `TrimToNext`：保留每次触键，前音在下一个起点截断，嵌套长音在
//!   后续音符结束后以延续片段恢复尾部；
//! - `MergeOverlaps`：同组重叠区间求并集（首尾相接不合并）。
//!
//! 编辑内核与 MIDI 导出共用本模块，保证同一组参数得到一致结果。

use std::collections::HashMap;

/// 分组方式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OrGrouping {
    /// 同一轨道 + 音高（默认）。
    #[default]
    SameTrack,
    /// 同一 MIDI 归属（端口/通道）+ 音高。
    PortChannel,
    /// 仅音高（跨所有轨道，高风险）。
    AllTracks,
}

/// 去重模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OrMode {
    /// 完全重复音符。
    #[default]
    ExactDuplicate,
    /// 移除被完全覆盖的音符。
    RemoveCovered,
    /// 保留触键的重叠消除（截断 + 尾部延续）。
    TrimToNext,
    /// 合并重叠区间。
    MergeOverlaps,
}

/// 选择歧义时的保留优先级。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OrPriority {
    #[default]
    OriginalOrder,
    MaxVelocity,
    Longest,
    EarliestStart,
    LatestStart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrOptions {
    pub grouping: OrGrouping,
    pub mode: OrMode,
    pub priority: OrPriority,
}

impl Default for OrOptions {
    fn default() -> Self {
        Self {
            grouping: OrGrouping::SameTrack,
            mode: OrMode::ExactDuplicate,
            priority: OrPriority::OriginalOrder,
        }
    }
}

/// 流式输入音符（同一 key 桶内按 start 有序）。
#[derive(Clone, Copy, Debug)]
pub struct OrInput {
    /// 调用方唯一标识（编辑内核使用 note.id；导出使用索引）。
    pub handle: u32,
    pub track: u16,
    pub port: u8,
    pub channel: u8,
    pub start_tick: u32,
    pub end_tick: u32,
    pub velocity: u8,
}

/// 算法输出的决策命令。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrCommand {
    /// 原样保留。
    Keep { handle: u32 },
    /// 删除。
    Remove { handle: u32 },
    /// 修改原音符的起止（保留 id/轨道/力度）。
    Modify {
        handle: u32,
        start_tick: u32,
        end_tick: u32,
    },
    /// 基于源音符属性新增一个延续片段（新音符，需分配新 id）。
    AddSegment {
        source: u32,
        start_tick: u32,
        end_tick: u32,
    },
}

/// 分析统计（不产生计划副本）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OrStats {
    pub original: u64,
    pub removed: u64,
    pub modified: u64,
    pub added: u64,
    pub after: u64,
}

fn group_key(note: &OrInput, grouping: OrGrouping) -> u32 {
    match grouping {
        OrGrouping::SameTrack => u32::from(note.track),
        OrGrouping::PortChannel => (u32::from(note.port) << 8) | u32::from(note.channel),
        OrGrouping::AllTracks => 0,
    }
}

/// `a` 是否应优先于 `b` 保留（平局按 arrival order 早者优先）。
fn better(a: &OrInput, a_order: u64, b: &OrInput, b_order: u64, priority: OrPriority) -> bool {
    let ordered = match priority {
        OrPriority::OriginalOrder => std::cmp::Ordering::Equal,
        OrPriority::MaxVelocity => a.velocity.cmp(&b.velocity),
        OrPriority::Longest => {
            let la = a.end_tick.saturating_sub(a.start_tick);
            let lb = b.end_tick.saturating_sub(b.start_tick);
            la.cmp(&lb)
        }
        OrPriority::EarliestStart => b.start_tick.cmp(&a.start_tick),
        OrPriority::LatestStart => a.start_tick.cmp(&b.start_tick),
    };
    match ordered {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => a_order < b_order,
    }
}

struct ExactState {
    current_start: Option<u32>,
    entries: HashMap<(u32, u32, u8), (OrInput, u64)>,
}

impl ExactState {
    fn new() -> Self {
        Self {
            current_start: None,
            entries: HashMap::new(),
        }
    }

    fn flush(&mut self, sink: &mut dyn FnMut(OrCommand)) {
        for (_, (note, _)) in self.entries.drain() {
            sink(OrCommand::Keep {
                handle: note.handle,
            });
        }
    }

    fn push(
        &mut self,
        note: OrInput,
        order: u64,
        priority: OrPriority,
        sink: &mut dyn FnMut(OrCommand),
    ) {
        match self.current_start {
            Some(cs) if note.start_tick > cs => {
                self.flush(sink);
                self.current_start = Some(note.start_tick);
            }
            None => self.current_start = Some(note.start_tick),
            _ => {}
        }
        let key = (note.start_tick, note.end_tick, note.velocity);
        if let Some((best, best_order)) = self.entries.get_mut(&key) {
            if better(&note, order, best, *best_order, priority) {
                sink(OrCommand::Remove {
                    handle: best.handle,
                });
                *best = note;
                *best_order = order;
            } else {
                sink(OrCommand::Remove {
                    handle: note.handle,
                });
            }
        } else {
            self.entries.insert(key, (note, order));
        }
    }

    fn finish(&mut self, sink: &mut dyn FnMut(OrCommand)) {
        self.flush(sink);
    }
}

struct CoveredState {
    max_end: Option<u32>,
    current_start: Option<u32>,
    best: Option<(OrInput, u64)>,
}

impl CoveredState {
    fn new() -> Self {
        Self {
            max_end: None,
            current_start: None,
            best: None,
        }
    }

    fn flush(&mut self, sink: &mut dyn FnMut(OrCommand)) {
        if let Some((best, _)) = self.best.take() {
            if self.max_end.is_some_and(|m| best.end_tick <= m) {
                sink(OrCommand::Remove {
                    handle: best.handle,
                });
            } else {
                sink(OrCommand::Keep {
                    handle: best.handle,
                });
                self.max_end = Some(best.end_tick);
            }
        }
        self.current_start = None;
    }

    fn push(
        &mut self,
        note: OrInput,
        order: u64,
        priority: OrPriority,
        sink: &mut dyn FnMut(OrCommand),
    ) {
        match self.current_start {
            Some(cs) if note.start_tick > cs => {
                self.flush(sink);
                self.current_start = Some(note.start_tick);
            }
            None => self.current_start = Some(note.start_tick),
            _ => {}
        }
        match &self.best {
            None => self.best = Some((note, order)),
            Some((best, best_order)) => {
                // 同起点：优先更长，平局按保留优先级。
                let new_better = note.end_tick > best.end_tick
                    || (note.end_tick == best.end_tick
                        && better(&note, order, best, *best_order, priority));
                if new_better {
                    sink(OrCommand::Remove {
                        handle: best.handle,
                    });
                    self.best = Some((note, order));
                } else {
                    sink(OrCommand::Remove {
                        handle: note.handle,
                    });
                }
            }
        }
    }

    fn finish(&mut self, sink: &mut dyn FnMut(OrCommand)) {
        self.flush(sink);
    }
}

struct Cluster {
    start_min: u32,
    end_max: u32,
    base: OrInput,
    base_order: u64,
}

struct MergeState {
    cluster: Option<Cluster>,
}

impl MergeState {
    fn new() -> Self {
        Self { cluster: None }
    }

    fn flush(&mut self, sink: &mut dyn FnMut(OrCommand)) {
        if let Some(cluster) = self.cluster.take() {
            if cluster.base.start_tick == cluster.start_min
                && cluster.base.end_tick == cluster.end_max
            {
                sink(OrCommand::Keep {
                    handle: cluster.base.handle,
                });
            } else {
                sink(OrCommand::Modify {
                    handle: cluster.base.handle,
                    start_tick: cluster.start_min,
                    end_tick: cluster.end_max,
                });
            }
        }
    }

    fn push(
        &mut self,
        note: OrInput,
        order: u64,
        priority: OrPriority,
        sink: &mut dyn FnMut(OrCommand),
    ) {
        if let Some(cluster) = self.cluster.as_mut()
            && note.start_tick < cluster.end_max
        {
            cluster.end_max = cluster.end_max.max(note.end_tick);
            if better(&note, order, &cluster.base, cluster.base_order, priority) {
                sink(OrCommand::Remove {
                    handle: cluster.base.handle,
                });
                cluster.base = note;
                cluster.base_order = order;
            } else {
                sink(OrCommand::Remove {
                    handle: note.handle,
                });
            }
            return;
        }
        self.flush(sink);
        self.cluster = Some(Cluster {
            start_min: note.start_tick,
            end_max: note.end_tick,
            base: note,
            base_order: order,
        });
    }

    fn finish(&mut self, sink: &mut dyn FnMut(OrCommand)) {
        self.flush(sink);
    }
}

struct TrimEntry {
    note: OrInput,
    seg_start: u32,
    primary_emitted: bool,
}

struct TrimState {
    current_start: Option<u32>,
    cohort_best: Option<(OrInput, u64)>,
    stack: Vec<TrimEntry>,
    now: u32,
}

fn emit_trim_segment(entry: &mut TrimEntry, end: u32, sink: &mut dyn FnMut(OrCommand)) {
    if !entry.primary_emitted {
        entry.primary_emitted = true;
        if entry.seg_start == entry.note.start_tick && end == entry.note.end_tick {
            sink(OrCommand::Keep {
                handle: entry.note.handle,
            });
        } else {
            sink(OrCommand::Modify {
                handle: entry.note.handle,
                start_tick: entry.note.start_tick,
                end_tick: end,
            });
        }
    } else {
        sink(OrCommand::AddSegment {
            source: entry.note.handle,
            start_tick: entry.seg_start,
            end_tick: end,
        });
    }
}

impl TrimState {
    fn new() -> Self {
        Self {
            current_start: None,
            cohort_best: None,
            stack: Vec::new(),
            now: 0,
        }
    }

    fn flush_cohort(&mut self, sink: &mut dyn FnMut(OrCommand)) {
        if let Some((note, _)) = self.cohort_best.take() {
            let s = note.start_tick;
            self.advance_to(s, sink);
            self.now = s;
            self.stack.push(TrimEntry {
                note,
                seg_start: s,
                primary_emitted: false,
            });
        }
        self.current_start = None;
    }

    fn advance_to(&mut self, s: u32, sink: &mut dyn FnMut(OrCommand)) {
        loop {
            let Some(top) = self.stack.last() else {
                return;
            };
            if top.note.end_tick <= self.now {
                self.stack.pop();
                continue;
            }
            if top.note.end_tick <= s {
                let end = top.note.end_tick;
                if let Some(entry) = self.stack.last_mut() {
                    emit_trim_segment(entry, end, sink);
                }
                self.now = end;
                self.stack.pop();
                if let Some(parent) = self.stack.last_mut() {
                    parent.seg_start = self.now;
                }
                continue;
            }
            // 当前音符跨过新起点：在新起点前截断（或修正片段），保留在栈中等待尾部延续。
            if top.seg_start < s
                && let Some(entry) = self.stack.last_mut()
            {
                emit_trim_segment(entry, s, sink);
            }
            return;
        }
    }

    fn push(
        &mut self,
        note: OrInput,
        order: u64,
        priority: OrPriority,
        sink: &mut dyn FnMut(OrCommand),
    ) {
        match self.current_start {
            Some(cs) if note.start_tick > cs => {
                self.flush_cohort(sink);
                self.current_start = Some(note.start_tick);
                self.cohort_best = Some((note, order));
            }
            None => {
                self.current_start = Some(note.start_tick);
                self.cohort_best = Some((note, order));
            }
            _ => match &self.cohort_best {
                None => self.cohort_best = Some((note, order)),
                Some((best, best_order)) => {
                    if better(&note, order, best, *best_order, priority) {
                        sink(OrCommand::Remove {
                            handle: best.handle,
                        });
                        self.cohort_best = Some((note, order));
                    } else {
                        sink(OrCommand::Remove {
                            handle: note.handle,
                        });
                    }
                }
            },
        }
    }

    fn finish(&mut self, sink: &mut dyn FnMut(OrCommand)) {
        self.flush_cohort(sink);
        while let Some(mut entry) = self.stack.pop() {
            if entry.note.end_tick <= self.now {
                continue;
            }
            let end = entry.note.end_tick;
            emit_trim_segment(&mut entry, end, sink);
            self.now = end;
            if let Some(parent) = self.stack.last_mut() {
                parent.seg_start = self.now;
            }
        }
    }
}

enum GroupState {
    Exact(ExactState),
    Covered(CoveredState),
    Merge(MergeState),
    Trim(TrimState),
}

impl GroupState {
    fn new(mode: OrMode) -> Self {
        match mode {
            OrMode::ExactDuplicate => Self::Exact(ExactState::new()),
            OrMode::RemoveCovered => Self::Covered(CoveredState::new()),
            OrMode::MergeOverlaps => Self::Merge(MergeState::new()),
            OrMode::TrimToNext => Self::Trim(TrimState::new()),
        }
    }

    fn push(
        &mut self,
        note: OrInput,
        order: u64,
        priority: OrPriority,
        sink: &mut dyn FnMut(OrCommand),
    ) {
        match self {
            Self::Exact(s) => s.push(note, order, priority, sink),
            Self::Covered(s) => s.push(note, order, priority, sink),
            Self::Merge(s) => s.push(note, order, priority, sink),
            Self::Trim(s) => s.push(note, order, priority, sink),
        }
    }

    fn finish(&mut self, sink: &mut dyn FnMut(OrCommand)) {
        match self {
            Self::Exact(s) => s.finish(sink),
            Self::Covered(s) => s.finish(sink),
            Self::Merge(s) => s.finish(sink),
            Self::Trim(s) => s.finish(sink),
        }
    }
}

/// 流式运行 OR；输入必须按 `start_tick` 非降序（同一 key 桶）。
/// 返回输入音符总数。
pub fn run_overlap_remover(
    notes: impl IntoIterator<Item = OrInput>,
    opts: OrOptions,
    sink: &mut dyn FnMut(OrCommand),
) -> u64 {
    let mut groups: HashMap<u32, GroupState> = HashMap::new();
    let mut count = 0u64;
    for note in notes {
        let order = count;
        count += 1;
        let key = group_key(&note, opts.grouping);
        let state = groups
            .entry(key)
            .or_insert_with(|| GroupState::new(opts.mode));
        state.push(note, order, opts.priority, sink);
    }
    for state in groups.values_mut() {
        state.finish(sink);
    }
    count
}

/// 只统计分析结果，不保存计划副本。
pub fn analyze_overlap_remover(
    notes: impl IntoIterator<Item = OrInput>,
    opts: OrOptions,
) -> OrStats {
    let mut stats = OrStats::default();
    let mut sink = |cmd: OrCommand| match cmd {
        OrCommand::Keep { .. } => {}
        OrCommand::Remove { .. } => stats.removed += 1,
        OrCommand::Modify { .. } => stats.modified += 1,
        OrCommand::AddSegment { .. } => stats.added += 1,
    };
    stats.original = run_overlap_remover(notes, opts, &mut sink);
    stats.after = stats.original - stats.removed + stats.added;
    stats
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(handle: u32, start: u32, end: u32) -> OrInput {
        OrInput {
            handle,
            track: 0,
            port: 0,
            channel: 0,
            start_tick: start,
            end_tick: end,
            velocity: 100,
        }
    }

    fn run(notes: &[OrInput], opts: OrOptions) -> Vec<OrCommand> {
        let mut out = Vec::new();
        run_overlap_remover(notes.iter().copied(), opts, &mut |cmd| out.push(cmd));
        out
    }

    #[test]
    fn exact_duplicate_keeps_one_and_ignores_different_velocity() {
        let mut a = n(1, 0, 10);
        let b = n(2, 0, 10);
        let mut c = n(3, 0, 10);
        c.velocity = 90;
        a.track = 0;
        let out = run(
            &[a, b, c],
            OrOptions {
                mode: OrMode::ExactDuplicate,
                ..Default::default()
            },
        );
        assert!(out.contains(&OrCommand::Keep { handle: 1 }));
        assert!(out.contains(&OrCommand::Remove { handle: 2 }));
        assert!(out.contains(&OrCommand::Keep { handle: 3 }));
    }

    #[test]
    fn remove_covered_drops_inner_keeps_outer_and_touching() {
        let out = run(
            &[n(1, 0, 100), n(2, 10, 20), n(3, 100, 120)],
            OrOptions {
                mode: OrMode::RemoveCovered,
                ..Default::default()
            },
        );
        assert!(out.contains(&OrCommand::Keep { handle: 1 }));
        assert!(out.contains(&OrCommand::Remove { handle: 2 }));
        assert!(out.contains(&OrCommand::Keep { handle: 3 }));
    }

    #[test]
    fn trim_to_next_splits_nested_long_note_with_tail() {
        let out = run(
            &[n(1, 0, 100), n(2, 10, 20)],
            OrOptions {
                mode: OrMode::TrimToNext,
                ..Default::default()
            },
        );
        assert!(out.contains(&OrCommand::Modify {
            handle: 1,
            start_tick: 0,
            end_tick: 10,
        }));
        assert!(out.contains(&OrCommand::Keep { handle: 2 }));
        assert!(out.contains(&OrCommand::AddSegment {
            source: 1,
            start_tick: 20,
            end_tick: 100,
        }));
    }

    #[test]
    fn trim_to_next_two_level_nesting_restores_tails_in_order() {
        let out = run(
            &[n(1, 0, 100), n(2, 10, 50), n(3, 20, 30)],
            OrOptions {
                mode: OrMode::TrimToNext,
                ..Default::default()
            },
        );
        assert!(out.contains(&OrCommand::Modify {
            handle: 1,
            start_tick: 0,
            end_tick: 10,
        }));
        assert!(out.contains(&OrCommand::Modify {
            handle: 2,
            start_tick: 10,
            end_tick: 20,
        }));
        assert!(out.contains(&OrCommand::Keep { handle: 3 }));
        assert!(out.contains(&OrCommand::AddSegment {
            source: 2,
            start_tick: 30,
            end_tick: 50,
        }));
        assert!(out.contains(&OrCommand::AddSegment {
            source: 1,
            start_tick: 50,
            end_tick: 100,
        }));
    }

    #[test]
    fn merge_overlaps_joins_union_but_not_touching() {
        let out = run(
            &[n(1, 0, 10), n(2, 5, 20), n(3, 20, 30)],
            OrOptions {
                mode: OrMode::MergeOverlaps,
                ..Default::default()
            },
        );
        assert!(out.contains(&OrCommand::Modify {
            handle: 1,
            start_tick: 0,
            end_tick: 20,
        }));
        assert!(out.contains(&OrCommand::Remove { handle: 2 }));
        assert!(out.contains(&OrCommand::Keep { handle: 3 }));
    }

    #[test]
    fn grouping_by_track_is_independent_and_all_tracks_merges() {
        let mut a = n(1, 0, 10);
        let mut b = n(2, 0, 10);
        b.track = 1;
        let per_track = run(
            &[a, b],
            OrOptions {
                mode: OrMode::ExactDuplicate,
                grouping: OrGrouping::SameTrack,
                ..Default::default()
            },
        );
        assert!(per_track.contains(&OrCommand::Keep { handle: 1 }));
        assert!(per_track.contains(&OrCommand::Keep { handle: 2 }));

        a.track = 0;
        let all = run(
            &[a, b],
            OrOptions {
                mode: OrMode::ExactDuplicate,
                grouping: OrGrouping::AllTracks,
                ..Default::default()
            },
        );
        assert!(all.contains(&OrCommand::Keep { handle: 1 }));
        assert!(all.contains(&OrCommand::Remove { handle: 2 }));
    }

    #[test]
    fn all_tracks_rejects_same_pitch_duplicate_across_tracks_via_grouping() {
        // PortChannel 同端口/通道跨轨视为同组。
        let mut a = n(1, 0, 10);
        let mut b = n(2, 0, 10);
        b.track = 2;
        a.port = 0;
        a.channel = 3;
        b.port = 0;
        b.channel = 3;
        let out = run(
            &[a, b],
            OrOptions {
                mode: OrMode::ExactDuplicate,
                grouping: OrGrouping::PortChannel,
                ..Default::default()
            },
        );
        assert!(out.contains(&OrCommand::Remove { handle: 2 }));
    }

    #[test]
    fn analysis_stats_match_trim_split() {
        let stats = analyze_overlap_remover(
            [n(1, 0, 100), n(2, 10, 20)],
            OrOptions {
                mode: OrMode::TrimToNext,
                ..Default::default()
            },
        );
        assert_eq!(stats.original, 2);
        assert_eq!(stats.removed, 0);
        assert_eq!(stats.modified, 1);
        assert_eq!(stats.added, 1);
        assert_eq!(stats.after, 3);
    }

    #[test]
    fn priority_controls_merged_base_attributes() {
        let mut a = n(1, 0, 20);
        a.velocity = 60;
        let mut b = n(2, 5, 10);
        b.velocity = 120;
        let out = run(
            &[a, b],
            OrOptions {
                mode: OrMode::MergeOverlaps,
                priority: OrPriority::MaxVelocity,
                ..Default::default()
            },
        );
        assert!(out.contains(&OrCommand::Remove { handle: 1 }));
        assert!(out.contains(&OrCommand::Modify {
            handle: 2,
            start_tick: 0,
            end_tick: 20,
        }));
    }
}
