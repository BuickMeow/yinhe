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
    /// 因实时预算收缩而被提前筛掉的起音数（尚未被派发层取走）。
    rejected: u64,
}

impl Onsets {
    // 每累积两倍预算就线性分区，避免极端单 tick 的内存随输入无界增长。
    pub fn push(&mut self, note: Onset, limit: usize) {
        self.push_tracked(note, limit);
    }

    /// 压入候选并返回本次分配的序号（与 `take_selected_serials` 对应）。
    pub fn push_tracked(&mut self, mut note: Onset, limit: usize) -> usize {
        let order = self.serial;
        note.order = Reverse(order);
        self.serial += 1;
        self.notes.push(note);
        if self.notes.len() >= limit.saturating_mul(2) {
            self.trim(limit);
        }
        order
    }

    /// 按预算选出候选并返回保留者的序号（升序 = 原始派发顺序）。
    /// 用于稀疏交错 tick 的两阶段派发：先全局按预算挑选，再按原顺序
    /// 把 NoteOn 插回对应 PC/CC 之间。
    pub fn take_selected_serials(&mut self, limit: usize) -> Vec<usize> {
        self.trim(limit);
        let mut selected: Vec<usize> = self.notes.iter().map(|n| n.order.0).collect();
        selected.sort_unstable();
        self.notes.clear();
        self.serial = 0;
        selected
    }

    fn trim(&mut self, limit: usize) {
        if self.notes.len() > limit {
            self.notes.select_nth_unstable_by(limit, |a, b| b.cmp(a));
            let dropped = self.notes.len() - limit;
            self.notes.truncate(limit);
            self.rejected = self.rejected.saturating_add(dropped as u64);
        }
    }

    /// 取走自上次调用以来被筛选丢掉的起音数。
    pub fn take_rejected(&mut self) -> u64 {
        std::mem::take(&mut self.rejected)
    }
}

#[test]
fn burst_keeps_late_accent_and_long_note_in_source_order() {
    let mut batch = Onsets::default();
    let mut notes = Vec::new();
    for key in 0..100u8 {
        let note = Onset::new(
            if key == 99 { 120 } else { 2 },
            if key == 77 { 500 } else { 1 },
            key,
            0,
            1,
        );
        let serial = batch.push_tracked(note, 3);
        assert_eq!(serial, key as usize);
        notes.push(note);
    }
    let selected = batch.take_selected_serials(3);
    let keys: Vec<u8> = selected.iter().map(|&s| notes[s].key).collect();
    assert_eq!(keys, [0, 77, 99]);
    let serial = batch.push_tracked(Onset::new(1, 1, 55, 0, 1), 3);
    assert_eq!(serial, 0);
    assert_eq!(batch.take_selected_serials(3), [0]);
}

#[test]
#[ignore = "需要本地 MIDI，按原始 tick 重放峰值拍的起音"]
fn bench_onset_selection() {
    let path = std::env::var("YINHE_BENCH_MIDI").expect("指定 YINHE_BENCH_MIDI");
    let beat: u32 = std::env::var("YINHE_BENCH_BEAT")
        .expect("指定 YINHE_BENCH_BEAT")
        .parse()
        .expect("拍号");
    let model = yinhe_midi::parse_path(&path).expect("MIDI");
    let ppq = model.meta.ppq.max(1);
    let start = beat * ppq;
    let mut groups = std::collections::BTreeMap::new();
    for (key, bucket) in model.notes.iter().enumerate() {
        for note in bucket.range(start, start + ppq) {
            groups
                .entry(note.start_tick)
                .or_insert_with(Vec::new)
                .push(Onset::new(
                    note.velocity,
                    note.end_tick,
                    key as u8,
                    0,
                    note.track,
                ));
        }
    }
    assert!(!groups.is_empty());
    for limit in [64, 512, 8192] {
        let mut batch = Onsets::default();
        let mut times = Vec::new();
        let mut count = 0;
        for round in 0..10 {
            let t = std::time::Instant::now();
            let mut checksum = 0u64;
            for notes in groups.values() {
                let mut serial_notes = Vec::with_capacity(notes.len());
                for &note in notes {
                    batch.push_tracked(note, limit);
                    serial_notes.push(note);
                }
                for serial in batch.take_selected_serials(limit) {
                    let item = serial_notes[serial];
                    checksum = checksum.wrapping_mul(137).wrapping_add(
                        item.velocity as u64
                            + 256 * item.key as u64
                            + 65536 * item.end_tick as u64
                            + item.track as u64,
                    );
                }
            }
            let elapsed = t.elapsed();
            if round == 0 {
                count = checksum;
            } else {
                assert_eq!(count, checksum);
                times.push(elapsed);
            }
        }
        times.sort_unstable();
        println!(
            "limit={limit} ticks={} median={:?} checksum={count:x}",
            groups.len(),
            times[4]
        );
    }
}

#[test]
fn rejected_count_matches_dropped_onsets_across_trim_paths() {
    let mut batch = Onsets::default();
    for key in 0..100u8 {
        batch.push(Onset::new(key, 1, key, 0, 1), 3);
    }
    // push 阶段的 2x 触发裁剪 + 最终选择的裁剪，总拒绝数必须等于
    // 输入 100 - 最终保留 3，且只统计一次。
    let kept = batch.take_selected_serials(3).len();
    assert_eq!(kept, 3);
    assert_eq!(batch.take_rejected(), 97);
    assert_eq!(batch.take_rejected(), 0, "取走后必须清零");
    for key in 0..5u8 {
        batch.push(Onset::new(key, 1, key, 0, 1), 2);
    }
    assert_eq!(batch.take_selected_serials(2).len(), 2);
    assert_eq!(batch.take_rejected(), 3);
}

#[test]
fn streaming_selection_matches_full_stable_ranking() {
    let mut batch = Onsets::default();
    for limit in [0, 1, 3, 64, 512, 8192] {
        for len in [1, 128, 4096, 16385] {
            let mut all = Vec::new();
            for i in 0..len {
                let x = (i as u32).wrapping_mul(2654435761);
                let note = Onset::new((x >> 29) as u8, x % 4, (i % 128) as u8, x, i as u16);
                batch.push(note, limit);
                all.push(Onset {
                    order: Reverse(i),
                    ..note
                });
            }
            all.sort_unstable_by(|a, b| b.cmp(a));
            all.truncate(limit);
            let mut expected: Vec<usize> = all.iter().map(|n| n.order.0).collect();
            expected.sort_unstable();
            assert_eq!(batch.take_selected_serials(limit), expected);
        }
    }
}
