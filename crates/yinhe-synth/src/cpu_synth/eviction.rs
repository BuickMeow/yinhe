//! 全局复音限制。按声部数选择最弱的一批完整音色组。
use super::CpuSynth;
use std::{cmp::Ordering, ops::Range};

#[derive(Clone)]
pub(super) struct Group {
    held: bool,
    strength: f32,
    velocity: u8,
    range: Range<usize>,
    count: usize,
}

impl Group {
    fn priority(&self, other: &Self) -> Ordering {
        self.held
            .cmp(&other.held)
            .then(self.strength.total_cmp(&other.strength))
            .then(self.velocity.cmp(&other.velocity))
            .then(self.range.start.cmp(&other.range.start))
    }
}

/// 按中位数组分区，以实际活跃层数决定继续查找哪一半。
/// 每轮剩余组数至少减半，合计 O(组数)，前缀内部无须有序。
fn victim_count(mut groups: &mut [Group], mut excess: usize) -> usize {
    let mut taken = 0;
    while excess > 0 && !groups.is_empty() {
        let mid = groups.len() / 2;
        let (weak, pivot, strong) = groups.select_nth_unstable_by(mid, Group::priority);
        let layers: usize = weak.iter().map(|g| g.count).sum();
        if layers >= excess {
            groups = weak;
        } else {
            taken += mid + 1;
            excess = excess.saturating_sub(layers + pivot.count);
            groups = strong;
        }
    }
    taken
}

impl CpuSynth {
    /// 全局 voice 超限淘汰（块末调用）：按**组**淘汰（同一次 NoteOn 的多层
    /// 整组消失，避免鼓只剩左声道这类音色突变）。优先 release 中的组，
    /// 再按组中最强层的力度与包络乘积排序，平局先淘汰弱音、旧音。
    pub(super) fn evict_excess(&mut self, excess: usize) -> u64 {
        if excess == 0 {
            return 0;
        }
        // 起音和释放采样均连续追加，合批不移动 voice，retain 保序。
        // 直接保存连续区间，避免按组号重排和对每个 voice 二分查找。
        let groups = &mut self.eviction_scratch;
        groups.clear();
        let mut start = 0;
        for group in self.voices.chunk_by(|a, b| a.group == b.group) {
            let range = start..start + group.len();
            start = range.end;
            let mut held = false;
            let mut strength = 0.0f32;
            let mut velocity = u8::MAX;
            let mut count = 0;
            for v in group.iter().filter(|v| !v.is_killed()) {
                held |= !v.released;
                // delay / attack 阶段尚未达到峰值，不能把慢起音当静音。
                let level = if v.env_stage <= 1 {
                    v.env_level
                } else {
                    v.envelope
                };
                strength = strength.max(level * f32::from(v.velocity));
                velocity = velocity.min(v.velocity);
                count += 1;
            }
            if count != 0 {
                groups.push(Group {
                    held,
                    strength,
                    velocity,
                    range,
                    count,
                });
            }
        }
        let n = victim_count(groups, excess);
        let mut killed = 0u64;
        for group in &groups[..n] {
            for v in &mut self.voices[group.range.clone()] {
                if !v.is_killed() {
                    v.signal_kill(self.sample_rate);
                    killed += 1;
                }
            }
        }
        self.voice_stats.evicted_global = self.voice_stats.evicted_global.saturating_add(killed);
        killed
    }
}

#[test]
fn weighted_partition_matches_sorted_whole_groups() {
    let mut reference: Vec<_> = (0..37)
        .map(|i| Group {
            held: i % 3 != 0,
            strength: (i % 5) as f32,
            velocity: (i % 2) as u8,
            range: i..i + 1,
            count: 1 + i % 4,
        })
        .collect();
    let mut actual = reference.clone();
    reference.sort_unstable_by(Group::priority);
    let total: usize = reference.iter().map(|g| g.count).sum();
    for excess in 0..=total {
        actual.rotate_left(7);
        let n = victim_count(&mut actual, excess);
        let mut expected = 0;
        let mut layers = 0;
        while layers < excess {
            layers += reference[expected].count;
            expected += 1;
        }
        assert_eq!(n, expected);
        actual[..n].sort_unstable_by(Group::priority);
        for (a, b) in actual[..n].iter().zip(&reference) {
            assert_eq!(a.range, b.range);
        }
    }
}
