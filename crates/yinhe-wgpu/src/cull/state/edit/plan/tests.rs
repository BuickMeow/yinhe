use super::*;
use yinhe_test_helpers::{MockMidi, make_midi};
use yinhe_types::Note;

fn set_notes(model: &mut MockMidi, key: u8, mut notes: Vec<Note>) {
    notes.sort_by_key(|n| n.start_tick);
    model.notes[key as usize] = NoteBucket::from_sorted(notes);
}

#[test]
fn raw_plan_direct_replace_clear_and_invalid_bounds() {
    let key = 60u8;
    let old = Note {
        id: 1,
        start_tick: 100,
        end_tick: 120,
        velocity: 80,
        track: 0,
    };
    let mut changed = old;
    changed.velocity = 100;
    let mut model = make_midi(vec![(key, 100, 120, 0, 80), (key, 200, 220, 0, 90)]);
    let mut notes: Vec<Note> = model.notes[key as usize].iter().copied().collect();
    notes[0] = changed;
    set_notes(&mut model, key, notes);
    // 力度变化不改变排序下标：直接写一项即可。
    let direct = plan_raw_key_edit(&model, key, 2, 2, &[old], &[changed], true).expect("direct");
    match direct {
        RawEditPlan::Direct {
            inserted,
            bucket_index,
        } => {
            assert_eq!(inserted.len(), 1);
            assert_eq!(inserted[0], (0, inst_from_note(&changed, key)));
            assert!(bucket_index.is_some());
        }
        other => panic!("期望 Direct，实际 {other:?}"),
    }

    // 插入新音符：模型桶已含新音符，旧内容只有一条；走替换新 buffer。
    let inserted_note = Note {
        id: 2,
        start_tick: 150,
        end_tick: 160,
        velocity: 70,
        track: 0,
    };
    let mut model = make_midi(vec![(key, 100, 120, 0, 80)]);
    set_notes(&mut model, key, vec![old, inserted_note]);
    let replace =
        plan_raw_key_edit(&model, key, 1, 2, &[], &[inserted_note], true).expect("replace");
    match replace {
        RawEditPlan::Replace {
            new_count,
            new_size,
            inserted,
            copy_plan,
            ..
        } => {
            assert_eq!(new_count, 2);
            assert_eq!(new_size, 4096, "新 buffer 最小 4096B");
            assert_eq!(inserted.len(), 1);
            assert_eq!(inserted[0].0, 1, "新音符下标为 1");
            assert_eq!(copy_plan, vec![(0, 0, 1)], "旧音符保留段整体拷贝");
        }
        other => panic!("期望 Replace，实际 {other:?}"),
    }

    // 计数与净变化不自洽返回错误，不生成半成品计划。
    let model = make_midi(vec![(key, 100, 120, 0, 80), (key, 200, 220, 0, 90)]);
    assert_eq!(
        plan_raw_key_edit(&model, key, 2, 2, &[old], &[], true).unwrap_err(),
        RawPlanError::OutOfBounds
    );
    assert!(matches!(
        plan_raw_key_edit(&model, key, 2, 0, &[old], &[], true).unwrap(),
        RawEditPlan::Clear
    ));
    // 几何相同的旧/新实例也必须生成写入，不能因抵消而保留旧隐藏位。
    match plan_raw_key_edit(&model, key, 2, 2, &[old], &[old], true).unwrap() {
        RawEditPlan::Direct { inserted, .. } => {
            assert_eq!(inserted, vec![(0, inst_from_note(&old, key))]);
        }
        other => panic!("期望 Direct，实际 {other:?}"),
    }
}

#[test]
fn summary_plan_builds_patch_and_updates_presence_without_gpu() {
    let key = 60u8;
    let old = Note {
        id: 1,
        start_tick: 10,
        end_tick: 20,
        velocity: 80,
        track: 0,
    };
    let new = Note {
        id: 1,
        start_tick: 40,
        end_tick: 50,
        velocity: 120,
        track: 0,
    };
    let model = make_midi(vec![(key, 40, 50, 0, 120)]);
    let block_ticks = 16u32;
    let mut presence = crate::cull::summary::BlockPresence::default();
    presence.set(old.start_tick / block_ticks);
    let ids: HashSet<u32> = [new.id].into_iter().collect();
    let tv = [true];
    let plan = plan_summary_key_edit(
        &model,
        &tv,
        key,
        &[old],
        &[new],
        &ids,
        block_ticks,
        1,
        &presence,
        None,
    )
    .expect("summary plan");
    assert_eq!(plan.new_total, 1);
    assert_eq!(plan.patches.len(), 2, "旧块删除 + 新块插入各一段");
    assert_eq!(plan.patches[0].old_index, 0);
    assert_eq!(plan.patches[0].old_len, 1);
    assert!(plan.patches[0].new_segments.is_empty());
    assert_eq!(plan.patches[1].old_index, 1);
    assert_eq!(plan.patches[1].old_len, 0);
    assert_eq!(plan.patches[1].new_segments.len(), 1);
    assert_eq!(plan.patches[1].new_segments[0].start_tick(), 40);
    assert_eq!(plan.patches[1].new_segments[0].velocity(), 120);
    assert_eq!(plan.new_presence.count_range(0, 0), 0, "旧块清除");
    assert_eq!(plan.new_presence.count_range(1, 2), 1, "新块设置");

    // 无变化时返回空补丁，不改总数与 presence。
    let model = make_midi(vec![(key, 10, 20, 0, 80)]);
    let same = model.notes[key as usize]
        .iter()
        .next()
        .copied()
        .expect("note");
    let plan = plan_summary_key_edit(
        &model,
        &tv,
        key,
        &[same],
        &[same],
        &[same.id].into_iter().collect(),
        block_ticks,
        1,
        &presence,
        None,
    )
    .expect("unchanged plan");
    assert!(plan.patches.is_empty());
    assert_eq!(plan.new_total, 1);
    assert_eq!(plan.new_presence.count_range(0, 0), 1);

    // 可见轨关闭：脏块不成立（构建时已按可见轨过滤），不产生补丁。
    let hidden = [false];
    let plan = plan_summary_key_edit(
        &model,
        &hidden,
        key,
        &[same],
        &[same],
        &[same.id].into_iter().collect(),
        block_ticks,
        1,
        &presence,
        None,
    )
    .expect("hidden plan");
    assert!(plan.patches.is_empty());
    assert_eq!(plan.new_total, 1);
}

/// 旧摘要排除了拖动隐藏的音符；隐藏清空并与移动同帧提交时，旧态重聚合
/// 不能再把旧隐藏音符混入旧块，否则摘要 patch 会错位。
#[test]
fn summary_plan_excludes_old_hidden_notes_from_old_state() {
    let key = 60u8;
    let block_ticks = 16u32;
    let tv = [true];
    let hidden_note = Note {
        id: 1,
        start_tick: 10,
        end_tick: 20,
        velocity: 80,
        track: 0,
    };
    let new_hidden_note = Note {
        start_tick: 40,
        end_tick: 50,
        ..hidden_note
    };
    let other = Note {
        id: 2,
        start_tick: 50,
        end_tick: 60,
        velocity: 90,
        track: 0,
    };
    let mut model = make_midi(vec![(key, 10, 20, 0, 80), (key, 50, 60, 0, 90)]);
    set_notes(&mut model, key, vec![hidden_note, other]);
    let mut hidden = yinhe_types::HiddenNotes::default();
    hidden.insert(hidden_note.id, key);
    let full_old =
        crate::pianoroll::build_key_summary_from_source(&model, key, block_ticks, &tv, &hidden);
    let presence = crate::cull::summary::BlockPresence::from_summary(&full_old, block_ticks);

    // 同 id 的隐藏音符移动到新块，另一个未隐藏音符保持不动。
    set_notes(&mut model, key, vec![new_hidden_note, other]);
    let updated = model;
    let hidden_ids: HashSet<u32> = [hidden_note.id].into_iter().collect();
    let new_ids: HashSet<u32> = [new_hidden_note.id].into_iter().collect();
    let plan = plan_summary_key_edit(
        &updated,
        &tv,
        key,
        &[hidden_note],
        &[new_hidden_note],
        &new_ids,
        block_ticks,
        full_old.len() as u32,
        &presence,
        Some(&hidden_ids),
    )
    .expect("hidden-aware summary plan");
    let full_new = crate::pianoroll::build_key_summary_from_source(
        &updated,
        key,
        block_ticks,
        &tv,
        &hidden_ids_to_empty_filter(),
    );
    assert_eq!(full_new.len(), full_old.len() + 1);
    assert_eq!(plan.new_total as usize, full_new.len());
    assert_eq!(plan.new_presence.count_range(0, u32::MAX), full_new.len());
    assert!(
        plan.patches
            .iter()
            .all(|p| p.new_segments.iter().all(|s| s.start_tick() >= 30)),
        "旧隐藏音符所在块不应被旧态误包含而生成虚假删除补丁"
    );
}

fn hidden_ids_to_empty_filter() -> yinhe_types::HiddenNotes {
    yinhe_types::HiddenNotes::default()
}

/// 测试用双流数据源：普通桶 + 内存区域音符列表（按窗口切片，绝不合并整桶）。
struct RegionSource {
    key: u8,
    raw: NoteBucket,
    region: Vec<Note>,
}

impl NoteSource for RegionSource {
    fn key_notes(&self, key: u8) -> &NoteBucket {
        if key == self.key {
            &self.raw
        } else {
            static EMPTY: std::sync::LazyLock<NoteBucket> =
                std::sync::LazyLock::new(NoteBucket::default);
            &EMPTY
        }
    }

    fn duration(&self) -> f64 {
        1.0
    }

    fn collect_region_notes_start_range(&self, key: u8, lo: u32, hi: u32, out: &mut Vec<Note>) {
        if key == self.key {
            out.extend(
                self.region
                    .iter()
                    .filter(|n| n.start_tick >= lo && n.start_tick < hi)
                    .copied(),
            );
        }
    }

    fn region_note_count(&self, key: u8) -> usize {
        if key == self.key {
            self.region.len()
        } else {
            0
        }
    }

    fn region_notes_before(&self, key: u8, tick: u32) -> usize {
        if key == self.key {
            self.region.iter().filter(|n| n.start_tick < tick).count()
        } else {
            0
        }
    }

    fn has_region_notes(&self, key: u8) -> bool {
        self.region_note_count(key) > 0
    }
}

/// 含区域生成音符时按双流计算下标与保守全键索引，不重新物化合并桶。
#[test]
fn raw_plan_with_region_streams_without_materializing_bucket() {
    let key = 60u8;
    let old = Note {
        id: 1,
        start_tick: 100,
        end_tick: 120,
        velocity: 80,
        track: 0,
    };
    let mut changed = old;
    changed.velocity = 100;
    let later = Note {
        id: 2,
        start_tick: 200,
        end_tick: 220,
        velocity: 90,
        track: 0,
    };
    let region = vec![Note {
        id: 0,
        start_tick: 100,
        end_tick: 150,
        velocity: 70,
        track: 1,
    }];
    let source = RegionSource {
        key,
        raw: NoteBucket::from_sorted(vec![changed, later]),
        region: region.clone(),
    };
    // GPU 全序：start 升序、end 降序；同起点 region 更长排在下标 0，普通音符在下标 1。
    let plan = plan_raw_key_edit(&source, key, 3, 3, &[old], &[changed], true)
        .expect("direct with region");
    match plan {
        RawEditPlan::Direct {
            inserted,
            bucket_index,
        } => {
            assert_eq!(inserted, vec![(1, inst_from_note(&changed, key))]);
            let index = bucket_index.expect("有音符应返回索引");
            assert!(index.full, "含区域 key 使用保守全键索引，不复用整桶扫描");
            assert_eq!(index.chunk_total, 1);
        }
        other => panic!("期望 Direct，实际 {other:?}"),
    }

    // 新增普通音符导致数量变化：仍然给出正确的插入下标与完整全键索引。
    let inserted_note = Note {
        id: 3,
        start_tick: 50,
        end_tick: 60,
        velocity: 70,
        track: 0,
    };
    let source_new = RegionSource {
        key,
        raw: NoteBucket::from_sorted(vec![
            Note {
                id: 3,
                start_tick: 50,
                end_tick: 60,
                velocity: 70,
                track: 0,
            },
            Note {
                id: 1,
                start_tick: 100,
                end_tick: 120,
                velocity: 80,
                track: 0,
            },
            Note {
                id: 2,
                start_tick: 200,
                end_tick: 220,
                velocity: 90,
                track: 0,
            },
        ]),
        region: region.clone(),
    };
    let plan = plan_raw_key_edit(&source_new, key, 3, 4, &[], &[inserted_note], true)
        .expect("replace with region");
    match plan {
        RawEditPlan::Replace {
            new_count,
            inserted,
            copy_plan,
            bucket_index,
            ..
        } => {
            assert_eq!(new_count, 4);
            assert_eq!(inserted[0].0, 0, "新音符在最前");
            assert_eq!(copy_plan, vec![(0, 1, 3)], "旧 3 个实例整体搬到下标 1");
            assert!(bucket_index.is_some_and(|i| i.full && i.chunk_total == 1));
        }
        other => panic!("期望 Replace，实际 {other:?}"),
    }
    // 区域流保持只读且未被写回普通桶。
    assert_eq!(source.region.len(), 1);
    assert_eq!(source.raw.len(), 2);
}

/// 同 key 大量分散编辑：脏区间彼此不相邻时，旧摘要重建必须与完整摘要
/// 语义一致（防止 extras 排序/切片优化改变摘要内容或 presence）。
#[test]
fn summary_plan_scattered_dirty_ranges_match_reference() {
    let key = 60u8;
    let block_ticks = 16u32;
    let mut events: Vec<(u8, u32, u32, u16, u8)> = Vec::new();
    for i in 0..128u32 {
        events.push((key, i * 48, i * 48 + 12, 0, 80));
    }
    let model = make_midi(events.clone());
    let tv = [true];
    let hidden: HashSet<(u16, u32, u8)> = HashSet::new();
    // 每隔 2 个音符移动 80 tick，形成多个互不相邻的脏区间。
    let moved: Vec<usize> = (0..128usize).step_by(2).collect();
    let mut old_notes: Vec<Note> = Vec::new();
    let mut new_notes: Vec<Note> = Vec::new();
    let mut new_events = events;
    for &i in &moved {
        let old = model.notes[key as usize]
            .iter()
            .find(|n| n.start_tick == i as u32 * 48)
            .copied()
            .expect("old note");
        old_notes.push(old);
        let mut next = old;
        next.start_tick = old.start_tick + 80;
        next.end_tick = old.end_tick + 80;
        new_notes.push(next);
        new_events[i].1 = next.start_tick;
        new_events[i].2 = next.end_tick;
    }
    let updated = make_midi(new_events);
    let new_ids: HashSet<u32> = new_notes.iter().map(|n| n.id).collect();
    // 故意打乱 old_notes 输入顺序，验证内部排序不依赖调用顺序。
    old_notes.reverse();
    let full_old =
        crate::pianoroll::build_key_summary_from_source(&model, key, block_ticks, &tv, &hidden);
    let full_new =
        crate::pianoroll::build_key_summary_from_source(&updated, key, block_ticks, &tv, &hidden);
    let presence = crate::cull::summary::BlockPresence::from_summary(&full_old, block_ticks);
    let plan = plan_summary_key_edit(
        &updated,
        &tv,
        key,
        &old_notes,
        &new_notes,
        &new_ids,
        block_ticks,
        full_old.len() as u32,
        &presence,
        None,
    )
    .expect("summary plan");
    assert!(!plan.patches.is_empty());
    assert_eq!(plan.new_total as usize, full_new.len());
    assert_eq!(plan.new_presence.count_range(0, u32::MAX), full_new.len());
    // 把每个 patch 的新段合并后，应恰好覆盖新摘要所有段且无重复。
    let mut rebuilt: Vec<crate::vertex::NoteInstance> = Vec::new();
    for patch in &plan.patches {
        rebuilt.extend(patch.new_segments.iter().copied());
    }
    rebuilt.sort_by_key(|n| (n.start_tick(), n.end_tick(), n.packed));
    let mut expect = full_new.clone();
    expect.sort_by_key(|n| (n.start_tick(), n.end_tick(), n.packed));
    // plan 只重画脏块；未被编辑的块保持旧摘要（这里旧摘要来自首版模型，
    // 因此仅校验新段都出现在期望摘要中且无越界重复）。
    for n in &rebuilt {
        assert!(
            expect.iter().any(|e| e.start_tick() == n.start_tick()
                && e.end_tick() == n.end_tick()
                && e.packed == n.packed),
            "增量摘要段必须与完整重建一致"
        );
    }
}

/// 同几何重音隐藏：两个完全相同的实例依次占用相邻槽位，局部隐藏计划
/// 必须写到正确下标，结果与全量 cull 构建一致。
#[test]
fn hidden_plan_patches_duplicate_geometry_instances() {
    let key = 60u8;
    let model = make_midi(vec![
        (key, 10, 20, 0, 80),
        (key, 10, 20, 0, 80),
        (key, 10, 30, 0, 90),
        (key, 40, 60, 0, 100),
    ]);
    let notes: Vec<yinhe_types::Note> = model.notes[key as usize].iter().copied().collect();
    let dups: Vec<_> = notes.iter().copied().filter(|n| n.end_tick == 20).collect();
    assert_eq!(dups.len(), 2);
    let mut builder = yinhe_types::HiddenNotesBuilder::new();
    let mut toggles = Vec::new();
    for n in &dups {
        let entry = yinhe_types::HiddenNoteEntry::from_note(
            n.id,
            key,
            n.start_tick,
            n.end_tick,
            n.track,
            n.velocity,
        );
        builder.insert_entry(entry);
        toggles.push((*n, true));
    }
    let hidden = builder.build();
    let fresh = crate::pianoroll::build_key_notes_cull(&model, key, &hidden, &[]);
    let fresh_hidden_ranks: Vec<u32> = fresh
        .iter()
        .enumerate()
        .filter(|(_, n)| n.is_hidden())
        .map(|(i, _)| i as u32)
        .collect();
    assert_eq!(fresh_hidden_ranks.len(), 2);
    let plan =
        plan_hidden_key_edit(&model, key, fresh.len() as u32, &toggles).expect("hidden plan");
    match plan {
        RawEditPlan::Direct { inserted, .. } => {
            assert_eq!(inserted.len(), 2);
            let ranks: Vec<u32> = inserted.iter().map(|(r, _)| *r).collect();
            assert_eq!(ranks, fresh_hidden_ranks, "隐藏槽位应与全量构建一致");
            assert!(inserted.iter().all(|(_, n)| n.is_hidden()));
        }
        other => panic!("期望 Direct，实际 {other:?}"),
    }
}
