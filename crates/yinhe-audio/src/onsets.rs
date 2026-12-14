//! 实时过载时，在昂贵的音色查找、声部创建和到期堆入队前选择同批起音。
//! 先比较力度、持续时间，再以原顺序打破平局；发送前恢复原序。
use std::cmp::Reverse;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Onset {
    pub velocity: u8,
    pub end_tick: u32,
    order: Reverse<usize>,
    pub key: u8,
    pub dense: u32,
    pub track: u16,
}

impl Onset {
    pub fn new(velocity: u8, end_tick: u32, key: u8, dense: u32, track: u16) -> Self {
        Self {
            velocity,
            end_tick,
            order: Reverse(0),
            key,
            dense,
            track,
        }
    }
}

#[derive(Default)]
pub(crate) struct Onsets {
    notes: Vec<Onset>,
    serial: usize,
}

impl Onsets {
    // 每累积两倍预算就线性分区，避免极端单 tick 的内存随输入无界增长。
    pub fn push(&mut self, mut note: Onset, limit: usize) {
        note.order = Reverse(self.serial);
        self.serial += 1;
        self.notes.push(note);
        if self.notes.len() >= limit.saturating_mul(2) {
            self.trim(limit);
        }
    }

    fn trim(&mut self, limit: usize) {
        if self.notes.len() > limit {
            self.notes.select_nth_unstable_by(limit, |a, b| b.cmp(a));
            self.notes.truncate(limit);
        }
    }

    pub fn take_batch(&mut self, limit: usize) -> impl Iterator<Item = Onset> + '_ {
        if self.serial > limit {
            self.trim(limit);
            self.notes.sort_unstable_by_key(|n| n.order.0);
        }
        self.serial = 0;
        self.notes.drain(..)
    }
}

#[test]
fn burst_keeps_late_accent_and_long_note_in_source_order() {
    let mut batch = Onsets::default();
    for key in 0..100 {
        batch.push(
            Onset::new(
                if key == 99 { 120 } else { 2 },
                if key == 77 { 500 } else { 1 },
                key,
                0,
                1,
            ),
            3,
        );
    }
    assert_eq!(
        batch.take_batch(3).map(|n| n.key).collect::<Vec<_>>(),
        [0, 77, 99]
    );
    batch.push(Onset::new(1, 1, 55, 0, 1), 3);
    assert_eq!(batch.take_batch(3).next().map(|n| n.velocity), Some(1));
}
