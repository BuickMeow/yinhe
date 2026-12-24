//! NoteBucket / 增量统计随机差分测试。
//!
//! 固定种子生成密集单音高桶（跨两个块）与若干稀疏键，随机执行移动、跨键、
//! 拉伸、删除、插入及撤销/重做；每轮把当前模型与完整重建结果对比，并检查
//! 桶元数据、范围查询、音符身份内容与统计不变量。

use std::sync::Arc;

use yinhe_core::{NoteEvent, TrackData};
use yinhe_types::{BUCKET_CHUNK_CAP, KEY_COUNT, MAX_KEY, Note};

use crate::document::Document;
use crate::edit_state::ResizeSide;
use crate::history::UndoAction;

/// 确定性 xorshift64。
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

const DENSE_KEY: u8 = 60;
const DENSE_COUNT: usize = 66_000;
const DENSE_SPACING: u32 = 8;
const MAX_TICK: u32 = 560_000;
const TRACKS_USED: std::ops::RangeInclusive<u16> = 1..=4;

fn initial_doc() -> Document {
    let mut doc = Document::empty();
    // 确保 track 1..=4 可承载音符（Document::empty 自带 Master + 多音轨）。
    {
        let model = Arc::make_mut(&mut doc.data.model);
        while model.tracks.len() < 5 {
            let i = model.tracks.len();
            model.tracks.push(Arc::new(TrackData::new(0, i as u8)));
        }
    }
    let mut per_track: Vec<Vec<NoteEvent>> = vec![Vec::new(); *TRACKS_USED.end() as usize + 1];
    for i in 0..DENSE_COUNT {
        let track = TRACKS_USED.start() + (i as u16 % 4);
        let start = i as u32 * DENSE_SPACING;
        let len = 2 + (i as u32 % 17);
        let velocity = ((i * 37 + 5) % 128) as u8;
        per_track[track as usize].push(NoteEvent {
            id: 0,
            key: DENSE_KEY,
            start_tick: start,
            end_tick: start + len,
            velocity,
        });
    }
    for key in 61..=64u8 {
        for i in 0..1000u64 {
            let track = TRACKS_USED.start() + ((i + u64::from(key)) as u16 % 4);
            let start = ((i as u32 * 29 + u32::from(key) * 17) % MAX_TICK).max(1);
            let len = 1 + ((i as u32 * 13) % 90);
            let velocity = ((i * 53 + u64::from(key) * 7) % 128) as u8;
            per_track[track as usize].push(NoteEvent {
                id: 0,
                key,
                start_tick: start,
                end_tick: start + len,
                velocity,
            });
        }
    }
    {
        let model = Arc::make_mut(&mut doc.data.model);
        model.load_track_notes(per_track);
    }
    doc.edit.allow_overlapping_notes = true;
    doc
}

fn select_random(doc: &mut Document, rng: &mut Rng) {
    doc.edit.selected.clear();
    doc.edit.selected.filter = Default::default();
    let rects = 1 + rng.below(3) as usize;
    for _ in 0..rects {
        // 有时贴着块边界扫，覆盖同起点/跨块边界。
        let center = if rng.below(5) == 0 {
            let boundary = 65536u32 * DENSE_SPACING;
            boundary
                .saturating_add(rng.below(4000) as u32)
                .saturating_sub(2000)
        } else {
            rng.below(u64::from(MAX_TICK)) as u32
        };
        let width = 10 + rng.below(2200) as u32;
        let t0 = center.saturating_sub(width / 2);
        let t1 = t0.saturating_add(width).max(t0 + 1);
        let (klo, khi) = if rng.below(2) == 0 {
            (DENSE_KEY, DENSE_KEY)
        } else {
            let a = DENSE_KEY + rng.below(5) as u8;
            let b = DENSE_KEY + rng.below(5) as u8;
            (a.min(b), a.max(b))
        };
        let ta = TRACKS_USED.start() + rng.below(4) as u16;
        let tb = TRACKS_USED.start() + rng.below(4) as u16;
        doc.edit
            .selected
            .add_rect_track(t0, t1, klo, khi, ta.min(tb), ta.max(tb));
    }
    match rng.below(4) {
        0 => doc.edit.selected.filter.gate = Some((5, 24)),
        1 => doc.edit.selected.filter.velocity = Some((32, 120)),
        2 => doc.edit.selected.filter.track = Some((1, 2)),
        _ => {}
    }
    if rng.below(2) == 0 {
        let Document { data, edit, .. } = doc;
        edit.selected.materialize_pending(data.model.as_ref());
    }
}

fn note_tuple(n: &Note) -> (u32, u32, u32, u8, u16) {
    (n.id, n.start_tick, n.end_tick, n.velocity, n.track)
}

/// 按 id 归并的音符内容快照（用于校验撤销/重做内容精确恢复）。
fn content_snapshot(doc: &Document) -> Vec<(u8, u32, u32, u32, u8, u16)> {
    let mut out: Vec<(u8, u32, u32, u32, u8, u16)> =
        Vec::with_capacity(doc.data.model.note_count as usize);
    for key in 0..=MAX_KEY {
        for n in doc.data.model.notes[key as usize].iter() {
            out.push((key, n.id, n.start_tick, n.end_tick, n.velocity, n.track));
        }
    }
    out.sort_unstable();
    out
}

fn verify(doc: &Document, rng: &mut Rng, step: usize) {
    let model = &doc.data.model;
    let mut rebuilt = model.as_ref().clone();
    rebuilt.rebuild();

    assert_eq!(
        model.note_count, rebuilt.note_count,
        "第 {step} 轮 note_count 与完整重建不一致"
    );
    assert_eq!(model.bucket_note_count, rebuilt.bucket_note_count);
    assert_eq!(model.track_note_count, rebuilt.track_note_count);
    assert_eq!(model.track_audible_count, rebuilt.track_audible_count);
    assert_eq!(model.bucket_track_stats, rebuilt.bucket_track_stats);
    assert_eq!(model.tick_length, rebuilt.tick_length);

    let mut total_seen = 0usize;
    for key in 0..KEY_COUNT {
        let bucket = &model.notes[key];
        assert!(bucket.is_sorted(), "第 {step} 轮 key {key} 桶内未排序");
        let notes: Vec<Note> = bucket.iter().copied().collect();
        total_seen += notes.len();

        // 块边界与元数据逐块核对：每块非空、不超过块容量，len/first/last/max_end
        // 与按块序切出的实际音符一致。
        let metas = bucket.chunk_metas();
        let mut offset = 0usize;
        for (ci, meta) in metas.iter().enumerate() {
            assert!(
                meta.len > 0 && meta.len <= BUCKET_CHUNK_CAP,
                "第 {step} 轮 key {key} 第 {ci} 块大小非法: {}",
                meta.len
            );
            let slice = &notes[offset..offset + meta.len];
            assert_eq!(
                meta.first_start, slice[0].start_tick,
                "第 {step} 轮 key {key} 第 {ci} 块 first_start 漂移"
            );
            assert_eq!(
                meta.last_start,
                slice.last().expect("非空块").start_tick,
                "第 {step} 轮 key {key} 第 {ci} 块 last_start 漂移"
            );
            let max_end = slice.iter().map(|n| n.end_tick).max().unwrap_or(0);
            assert_eq!(
                meta.max_end, max_end,
                "第 {step} 轮 key {key} 第 {ci} 块 max_end 漂移"
            );
            offset += meta.len;
        }
        assert_eq!(offset, notes.len(), "第 {step} 轮 key {key} 块长度总和漂移");
        assert_eq!(
            bucket.max_end_tick(),
            notes.iter().map(|n| n.end_tick).max().unwrap_or(0),
            "第 {step} 轮 key {key} max_end_tick 漂移"
        );

        // 内容（id/起点/终点/力度/轨道）与完整重建一致。
        let mut cur: Vec<(u32, u32, u32, u8, u16)> = notes.iter().map(note_tuple).collect();
        let mut exp: Vec<(u32, u32, u32, u8, u16)> =
            rebuilt.notes[key].iter().map(note_tuple).collect();
        cur.sort_unstable_by_key(|x| x.0);
        exp.sort_unstable_by_key(|x| x.0);
        assert_eq!(cur, exp, "第 {step} 轮 key {key} 音符内容不一致");

        // 时间范围查询（起点范围 / 包含长音符）与规范桶逐项一致。
        let probes = [
            (0u32, 1u32),
            (0, 64),
            (250_000 + rng.below(2000) as u32, 251_500),
            (520_000 + rng.below(10_000) as u32, 540_000),
            (MAX_TICK.saturating_sub(100), MAX_TICK + 50),
            (rng.below(560_000) as u32, 570_000),
        ];
        for &(lo, hi) in &probes {
            let got: Vec<u32> = bucket.range(lo, hi).map(|n| n.id).collect();
            let expect: Vec<u32> = notes
                .iter()
                .filter(|n| n.start_tick >= lo && n.start_tick < hi)
                .map(|n| n.id)
                .collect();
            assert_eq!(
                got, expect,
                "第 {step} 轮 key {key} range({lo},{hi}) 不一致"
            );
            let got_long: Vec<u32> = bucket.range_including_long(lo, hi).map(|n| n.id).collect();
            let expect_long: Vec<u32> = notes
                .iter()
                .filter(|n| n.start_tick < hi && n.end_tick >= lo)
                .map(|n| n.id)
                .collect();
            assert_eq!(
                got_long, expect_long,
                "第 {step} 轮 key {key} range_including_long({lo},{hi}) 不一致"
            );
            let expect_count = notes.iter().filter(|n| n.start_tick < lo).count();
            assert_eq!(
                bucket.count_before_tick(lo),
                expect_count,
                "第 {step} 轮 key {key} count_before_tick({lo}) 不一致"
            );
        }
    }
    assert_eq!(
        total_seen as u32, model.note_count,
        "统计总数与实际音符不符"
    );
}

#[test]
fn randomized_edits_match_full_rebuild_every_round() {
    let mut doc = initial_doc();
    let mut rng = Rng::new(0x9e37_79b9_7f4a_7c15);
    verify(&doc, &mut rng, 0);

    for step in 1..=48usize {
        select_random(&mut doc, &mut rng);
        let before = content_snapshot(&doc);
        let snapshot = doc.capture_snapshot();
        let action: Option<UndoAction> = match rng.below(9) {
            0 | 1 => {
                let mut dt = rng.below(81) as i64 - 40;
                let mut dk = rng.below(5) as i32 - 2;
                if dt == 0 && dk == 0 {
                    dt = 3;
                }
                // 让跨键移动周期性出现。
                if step % 4 == 0 {
                    dk = if step % 8 == 0 { 1 } else { -1 };
                }
                doc.move_selected_notes(dt, dk)
            }
            2 => {
                let mut dt = rng.below(61) as i64 - 30;
                if dt == 0 {
                    dt = 7;
                }
                doc.resize_selected_notes(
                    if rng.below(2) == 0 {
                        ResizeSide::Left
                    } else {
                        ResizeSide::Right
                    },
                    dt,
                )
            }
            3 => {
                let mut semis = rng.below(7) as i8 - 3;
                if semis == 0 {
                    semis = 1;
                }
                doc.transpose_selected(semis)
            }
            4 => doc.delete_selected(),
            5 => {
                let key = DENSE_KEY + rng.below(5) as u8;
                let track = TRACKS_USED.start() + rng.below(4) as u16;
                let start = rng.below(u64::from(MAX_TICK)) as u32;
                let len = 1 + rng.below(180) as u32;
                let velocity = rng.below(128) as u8;
                doc.add_note(
                    track,
                    NoteEvent {
                        id: 0,
                        key,
                        start_tick: start,
                        end_tick: start + len,
                        velocity,
                    },
                )
            }
            6 => {
                // 密集区插入，专门覆盖跨块插入/元数据。
                let track = TRACKS_USED.start() + rng.below(4) as u16;
                let start = rng.below(u64::from(MAX_TICK)) as u32;
                doc.add_note(
                    track,
                    NoteEvent {
                        id: 0,
                        key: DENSE_KEY,
                        start_tick: start,
                        end_tick: start + 3,
                        velocity: 100,
                    },
                )
            }
            7 => doc.move_selected_notes(rng.below(9) as i64 - 4, 0),
            _ => doc.resize_selected_notes(ResizeSide::Right, rng.below(41) as i64 - 20),
        };
        let after = if let Some(a) = action {
            doc.push_undo(a, "random", snapshot);
            Some(content_snapshot(&doc))
        } else {
            None
        };

        verify(&doc, &mut rng, step);
        // 连续操作后再随机撤销/重做；用独立内容快照核对单步恢复语义。
        if after.is_some() && rng.below(2) == 0 {
            assert!(doc.undo(), "第 {step} 轮刚推入的 action 应可撤销");
            {
                let restored = content_snapshot(&doc);
                assert_eq!(restored, before, "第 {step} 轮撤销未恢复操作前内容");
                verify(&doc, &mut rng, step);
            }
            if rng.below(2) == 0 {
                assert!(doc.redo(), "第 {step} 轮撤销后应可重做");
                let redone = content_snapshot(&doc);
                assert_eq!(Some(redone), after, "第 {step} 轮重做未恢复操作后内容");
                verify(&doc, &mut rng, step);
            }
        }
    }
}
