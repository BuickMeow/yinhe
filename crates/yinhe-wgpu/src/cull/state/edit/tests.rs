use super::plan::inst_size;
use super::*;
use crate::GpuCaps;
use crate::cull::tests::headless_device;
use crate::pianoroll::{SUMMARY_BLOCK_TICKS, build_key_notes, build_key_summary_from_source};
use crate::resource::TrackedBuffer;
use crate::vertex::NoteInstance;
use std::collections::HashSet;
use yinhe_test_helpers::{MockMidi, make_midi};
use yinhe_types::{Note, NoteBucket, NoteSource};

fn read_buf(device: &Device, queue: &Queue, buf: &Buffer, size: u64) -> Vec<u8> {
    if size == 0 {
        return Vec::new();
    }
    let readback = device.create_buffer(&BufferDescriptor {
        label: Some("edit_readback"),
        size,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_buffer_to_buffer(buf, 0, &readback, 0, size);
    queue.submit([enc.finish()]);
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done2 = done.clone();
    readback.slice(..).map_async(MapMode::Read, move |_| {
        done2.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    assert!(done.load(std::sync::atomic::Ordering::SeqCst));
    let view = readback.slice(..).get_mapped_range().expect("map");
    let out = view.to_vec();
    drop(view);
    readback.unmap();
    out
}

fn new_cull(device: &Device, _local: bool) -> CullState {
    // 旧全驻留 GPU 工作区已退役，全部走生产 D 局部工作区。
    CullState::new_with_caps(device, GpuCaps::default())
}

fn full_upload(
    cull: &mut CullState,
    device: &Device,
    queue: &Queue,
    uniform_buf: &Buffer,
    model: &dyn NoteSource,
    tv: &[bool],
) {
    let hidden = HashSet::new();
    for key in 0u8..=u8::MAX {
        let notes = build_key_notes(model, key, &hidden, &[]);
        cull.upload_one_key(device, queue, uniform_buf, key, &notes)
            .expect("upload key");
    }
    for (level, &block) in SUMMARY_BLOCK_TICKS.iter().enumerate() {
        for key in 0u8..=u8::MAX {
            let notes = build_key_summary_from_source(model, key, block, tv, &hidden);
            let ok =
                cull.upload_summary_key_initial(device, queue, uniform_buf, level, key, &notes);
            assert!(ok, "upload summary level {level} key {key}");
        }
    }
}

type Snapshot = (Vec<(u8, Vec<u8>)>, Vec<(usize, u8, Vec<u8>)>);

fn snapshot(cull: &CullState, device: &Device, queue: &Queue) -> Snapshot {
    let mut raws = Vec::new();
    for key in 58u8..=64 {
        let bytes = match cull.raw().buffer(key) {
            Some(b) => {
                let n = cull.raw().count(key) as u64 * inst_size();
                read_buf(device, queue, b.inner(), n)
            }
            None => Vec::new(),
        };
        raws.push((key, bytes));
    }
    let mut sums = Vec::new();
    for (level, lvl) in cull.summary_levels().iter().enumerate() {
        for key in 58u8..=64 {
            let bytes = match lvl.buffer(key) {
                Some(b) => {
                    let n = lvl.count(key) as u64 * inst_size();
                    read_buf(device, queue, b.inner(), n)
                }
                None => Vec::new(),
            };
            sums.push((level, key, bytes));
        }
    }
    (raws, sums)
}

fn notes_of(model: &MockMidi, key: u8) -> Vec<Note> {
    model.notes[key as usize].iter().copied().collect()
}

fn set_notes(model: &mut MockMidi, key: u8, mut notes: Vec<Note>) {
    notes.sort_by_key(|n| n.start_tick);
    model.notes[key as usize] = NoteBucket::from_sorted(notes);
}

/// 同几何重音标记：仅当原始 key 内存在相邻同起点同终点实例时开启；
/// 首次上传无重音的 key 关闭（跳过压紧 prepass），插入重复后才保守开启。
/// 评估用：测量 D 局部工作区每帧 128 key 创建 compute BindGroup 的 CPU 成本。
#[test]
#[ignore]
fn workspace_bind_group_bench() {
    let Some((device, _queue)) = headless_device() else {
        return;
    };
    let mut cull = CullState::new_with_caps(&device, GpuCaps::default());
    let uniform_buf = device.create_buffer(&BufferDescriptor {
        label: Some("bind_bench_uniform"),
        size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let all_buf = TrackedBuffer::new(
        &device,
        &BufferDescriptor {
            label: Some("bind_bench_all"),
            size: 4096,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        },
    );
    let mut chunks = [0u32; yinhe_types::KEY_COUNT];
    for c in chunks.iter_mut().take(128) {
        *c = 8;
    }
    cull.layout_workspace(0, 127, &chunks, false)
        .expect("layout");
    let t = std::time::Instant::now();
    let mut made = 0u64;
    for _ in 0..50 {
        for key in 0..128u8 {
            let layout = cull.workspace().frame_layout(key).expect("layout");
            let shared = cull.shared().bindings(&uniform_buf);
            let _bg = shared.create_workspace_bind_group(key, &all_buf, cull.workspace(), layout);
            made += 1;
        }
    }
    let elapsed = t.elapsed();
    println!(
        "[bindgroup bench] {made} groups in {:.2}ms => {:.2}us/group, {:.3}ms per 128-key frame",
        elapsed.as_secs_f64() * 1e3,
        elapsed.as_secs_f64() * 1e6 / made as f64,
        elapsed.as_secs_f64() * 1e3 / 50.0
    );
}

#[test]
fn compact_key_flag_tracks_duplicate_geometry() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let uniform_buf = device.create_buffer(&BufferDescriptor {
        label: Some("compact_flag_uniform"),
        size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut cull = CullState::new_with_caps(&device, GpuCaps::default());
    let inst = |start: u32, end: u32, vel: u8| NoteInstance {
        start_tick: start,
        end_tick: end,
        packed: NoteInstance::pack(60, 0, vel),
    };
    let distinct = vec![inst(0, 10, 80), inst(0, 20, 90), inst(30, 40, 70)];
    cull.upload_one_key(&device, &queue, &uniform_buf, 60, &distinct)
        .expect("upload distinct");
    assert!(!cull.raw().compact_key(60), "无完全同几何重音时不启用压紧");

    let dup = vec![
        inst(0, 20, 80),
        inst(0, 20, 90),
        inst(0, 40, 70),
        inst(30, 40, 60),
    ];
    cull.upload_one_key(&device, &queue, &uniform_buf, 60, &dup)
        .expect("upload dup");
    assert!(cull.raw().compact_key(60), "相邻同起点同终点重音应开启压紧");

    // 摘要层布局不需要压紧 args（40B/chunk），原始层压缩 key 为 60B/chunk。
    let mut chunks = [0u32; yinhe_types::KEY_COUNT];
    chunks[60] = 4;
    cull.layout_workspace(60, 60, &chunks, false)
        .expect("raw layout");
    assert_eq!(
        cull.workspace()
            .frame_layout(60)
            .expect("raw key")
            .args_per_chunk,
        60
    );
    cull.layout_workspace(60, 60, &chunks, true)
        .expect("summary layout");
    assert_eq!(
        cull.workspace()
            .frame_layout(60)
            .expect("sum key")
            .args_per_chunk,
        40
    );
}

#[test]
fn randomized_incremental_edits_match_full_buffers_both_modes() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let uniform_buf = device.create_buffer(&BufferDescriptor {
        label: Some("edit_uniform"),
        size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    // 固定伪随机序列：覆盖同起点重复、跨轨、跨块、空 key 重建等。
    let mut seed = 0x1234_5678u32;
    let mut rnd = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        seed >> 8
    };
    let mut initial = Vec::new();
    for _id in 1..=60u32 {
        let key = 58 + (rnd() % 7) as u8;
        let start = rnd() % 900;
        let len = 1 + rnd() % 5;
        let track = (rnd() % 4) as u16;
        let vel = (rnd() % 127) as u8;
        // 用少量重复几何制造同起点/同终点排序与平票。
        let start = if rnd() % 4 == 0 { 0 } else { start };
        let len = if rnd() % 3 == 0 { 16 } else { len };
        initial.push((key, start, start + len, track, vel));
    }
    let mut model = make_midi(initial);
    for (i, n) in model.notes.iter_mut().enumerate() {
        let _ = (i, n);
    }
    // 让 id 从 1 开始递增（make_midi 已如此）。
    let tv = vec![true, false, true, true];
    let mut next_id = 1000u32;

    for local in [false, true] {
        let mut inc = new_cull(&device, local);
        full_upload(&mut inc, &device, &queue, &uniform_buf, &model, &tv);

        for step in 0..50u32 {
            let mut edits: Vec<IncrementalKeyEdit> = Vec::new();
            match rnd() % 6 {
                0 => {
                    // 插入
                    let key = 58 + (rnd() % 7) as u8;
                    let start = rnd() % 950;
                    let note = Note {
                        id: next_id,
                        start_tick: start,
                        end_tick: start + 1 + rnd() % 80,
                        velocity: (rnd() % 127) as u8,
                        track: (rnd() % 4) as u16,
                    };
                    next_id += 1;
                    let mut v = notes_of(&model, key);
                    v.push(note);
                    set_notes(&mut model, key, v);
                    edits.push(IncrementalKeyEdit {
                        key,
                        old_notes: vec![],
                        new_notes: vec![note],
                    });
                }
                1 => {
                    // 删除随机音符
                    let key = 58 + (rnd() % 7) as u8;
                    let mut v = notes_of(&model, key);
                    if !v.is_empty() {
                        let idx = rnd() as usize % v.len();
                        let gone = v.remove(idx);
                        set_notes(&mut model, key, v);
                        edits.push(IncrementalKeyEdit {
                            key,
                            old_notes: vec![gone],
                            new_notes: vec![],
                        });
                    }
                }
                2 => {
                    // 原地改力度/终点/轨
                    let key = 58 + (rnd() % 7) as u8;
                    let mut v = notes_of(&model, key);
                    if !v.is_empty() {
                        let idx = rnd() as usize % v.len();
                        let old = v[idx];
                        let mut new = old;
                        match rnd() % 3 {
                            0 => new.velocity = (rnd() % 127) as u8,
                            1 => new.end_tick = new.start_tick + 1 + rnd() % 200,
                            _ => new.track = (rnd() % 4) as u16,
                        }
                        v[idx] = new;
                        set_notes(&mut model, key, v);
                        edits.push(IncrementalKeyEdit {
                            key,
                            old_notes: vec![old],
                            new_notes: vec![new],
                        });
                    }
                }
                3 => {
                    // 同 key 移动起点（可能跨块）
                    let key = 58 + (rnd() % 7) as u8;
                    let mut v = notes_of(&model, key);
                    if !v.is_empty() {
                        let idx = rnd() as usize % v.len();
                        let old = v[idx];
                        let mut new = old;
                        new.start_tick = rnd() % 1000;
                        new.end_tick = new.start_tick + 1 + rnd() % 100;
                        v[idx] = new;
                        set_notes(&mut model, key, v);
                        edits.push(IncrementalKeyEdit {
                            key,
                            old_notes: vec![old],
                            new_notes: vec![new],
                        });
                    }
                }
                4 => {
                    // 跨 key 移动
                    let from = 58 + (rnd() % 7) as u8;
                    let to = 58 + (rnd() % 7) as u8;
                    let mut v = notes_of(&model, from);
                    if !v.is_empty() {
                        let idx = rnd() as usize % v.len();
                        let old = v.remove(idx);
                        let mut new = old;
                        new.start_tick = rnd() % 1000;
                        new.end_tick = new.start_tick + 1 + rnd() % 100;
                        set_notes(&mut model, from, v);
                        if from == to {
                            let mut v2 = notes_of(&model, to);
                            v2.push(new);
                            set_notes(&mut model, to, v2);
                            edits.push(IncrementalKeyEdit {
                                key: from,
                                old_notes: vec![old],
                                new_notes: vec![new],
                            });
                        } else {
                            let mut v2 = notes_of(&model, to);
                            v2.push(new);
                            set_notes(&mut model, to, v2);
                            edits.push(IncrementalKeyEdit {
                                key: from,
                                old_notes: vec![old],
                                new_notes: vec![],
                            });
                            edits.push(IncrementalKeyEdit {
                                key: to,
                                old_notes: vec![],
                                new_notes: vec![new],
                            });
                        }
                    }
                }
                _ => {
                    // 批量插入+删除混合在同一 key
                    let key = 58 + (rnd() % 7) as u8;
                    let mut v = notes_of(&model, key);
                    let mut old_notes = Vec::new();
                    let mut new_notes = Vec::new();
                    if !v.is_empty() {
                        let idx = rnd() as usize % v.len();
                        let gone = v.remove(idx);
                        old_notes.push(gone);
                    }
                    for _ in 0..(1 + rnd() % 3) {
                        let start = rnd() % 1000;
                        let note = Note {
                            id: next_id,
                            start_tick: start,
                            end_tick: start + 1 + rnd() % 100,
                            velocity: (rnd() % 127) as u8,
                            track: (rnd() % 4) as u16,
                        };
                        next_id += 1;
                        v.push(note);
                        new_notes.push(note);
                    }
                    set_notes(&mut model, key, v);
                    edits.push(IncrementalKeyEdit {
                        key,
                        old_notes,
                        new_notes,
                    });
                }
            }
            if !edits.is_empty() {
                assert!(
                    inc.apply_note_edits(&device, &queue, &uniform_buf, &model, &tv, &edits, None)
                        .is_some(),
                    "local={local} step={step}: 增量应用失败 edits={}",
                    edits.len()
                );
            }
            // 参考：全新 CullState 从当前模型全量上传。
            let mut reference = new_cull(&device, local);
            full_upload(&mut reference, &device, &queue, &uniform_buf, &model, &tv);
            let (inc_raw, inc_sums) = snapshot(&inc, &device, &queue);
            let (ref_raw, ref_sums) = snapshot(&reference, &device, &queue);
            assert_eq!(
                inc_raw, ref_raw,
                "local={local} step={step}: 原始层 buffer 与全量重建不一致"
            );
            assert_eq!(
                inc_sums, ref_sums,
                "local={local} step={step}: 摘要层 buffer 与全量重建不一致"
            );
        }
    }
}

/// 区域与普通音符共存的 key：普通音符增量编辑不再物化整桶，且原始层与
/// 摘要层结果与全量重建一致（覆盖区域排序/重叠/摘要合并）。
#[test]
fn incremental_raw_edit_with_region_matches_full_build() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    use std::sync::Arc;
    use yinhe_core::{NoteEvent, ProjectMeta, TrackData, YinModel};
    use yinhe_types::{MirinaeRegion, Region, RegionId};

    let uniform_buf = device.create_buffer(&BufferDescriptor {
        label: Some("region_edit_uniform"),
        size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut model = YinModel {
        tracks: vec![
            Arc::new(TrackData::new(0, 0)),
            Arc::new(TrackData::new(0, 1)),
        ],
        meta: ProjectMeta {
            ppq: 480,
            ..Default::default()
        },
        ..Default::default()
    };
    model.load_track_notes(vec![
        vec![
            NoteEvent {
                id: 0,
                start_tick: 240,
                end_tick: 300,
                key: 62,
                velocity: 50,
            },
            NoteEvent {
                id: 0,
                start_tick: 1000,
                end_tick: 1100,
                key: 62,
                velocity: 60,
            },
        ],
        Vec::new(),
    ]);
    model.rebuild();
    let geometry = Region::swept_line((0.0, 62.0), (480.0, 64.0), 120.0);
    assert!(model.insert_region(MirinaeRegion::new(RegionId(1), 1, geometry, 90)));
    model.bump_region_revision();
    model.rebuild_region_stats();
    assert_eq!(model.region_note_count, 3);

    let tv = vec![true, true];
    let mut inc = new_cull(&device, false);
    full_upload(&mut inc, &device, &queue, &uniform_buf, &model, &tv);
    let old = model.notes[62]
        .iter()
        .find(|n| n.start_tick == 240)
        .copied()
        .expect("raw note");
    model.update_note_by_id(62, old.id, |n| {
        n.start_tick = 20;
        n.end_tick = 80;
        n.velocity = 120;
    });
    model.rebuild_dirty();
    let new = model.notes[62]
        .iter()
        .find(|n| n.id == old.id)
        .copied()
        .expect("moved note");
    let edits = vec![IncrementalKeyEdit {
        key: 62,
        old_notes: vec![old],
        new_notes: vec![new],
    }];
    assert!(
        inc.apply_note_edits(&device, &queue, &uniform_buf, &model, &tv, &edits, None)
            .is_some(),
        "含区域 key 的普通音符增量编辑应成功"
    );

    let mut reference = new_cull(&device, false);
    full_upload(&mut reference, &device, &queue, &uniform_buf, &model, &tv);
    let (inc_raw, inc_sums) = snapshot(&inc, &device, &queue);
    let (ref_raw, ref_sums) = snapshot(&reference, &device, &queue);
    assert_eq!(inc_raw, ref_raw, "原始层应与全量重建一致");
    assert_eq!(inc_sums, ref_sums, "摘要层应与全量重建一致");
}

/// 重叠移动提交：旧隐藏实例与新非隐藏实例几何相同时必须重写，
/// 不得因抵消把旧实例的 HIDDEN_BIT 留在新槽位。
#[test]
fn overlap_move_clears_hidden_bits_on_replaced_instances() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let uniform_buf = device.create_buffer(&BufferDescriptor {
        label: Some("overlap_hidden_uniform"),
        size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let key = 60u8;
    let tv = vec![true, false];
    let empty_hidden = yinhe_types::HiddenNotes::default();

    for (filtered, initial) in [
        (false, vec![(key, 0, 100, 0, 100), (key, 100, 200, 0, 100)]),
        (
            false,
            vec![
                (key, 0, 100, 0, 100),
                (key, 0, 100, 0, 100),
                (key, 100, 200, 0, 100),
            ],
        ),
        (true, vec![(key, 0, 100, 0, 100), (key, 100, 200, 0, 100)]),
        (
            true,
            vec![
                (key, 0, 100, 0, 100),
                (key, 0, 100, 0, 100),
                (key, 100, 200, 0, 100),
            ],
        ),
    ] {
        let mut model = make_midi(initial);
        let mut cull = new_cull(&device, false);
        if filtered {
            cull.set_raw_track_filter(Some(&tv));
            let raw = crate::pianoroll::build_key_notes_cull(&model, key, &empty_hidden, &tv);
            cull.upload_one_key(&device, &queue, &uniform_buf, key, &raw)
                .expect("upload filtered raw");
        } else {
            full_upload(&mut cull, &device, &queue, &uniform_buf, &model, &tv);
        }
        let old_notes = notes_of(&model, key);
        let hide: Vec<(u8, Note, bool)> = old_notes.iter().map(|&n| (key, n, true)).collect();
        assert!(
            cull.apply_hidden_toggles(&device, &queue, &uniform_buf, &model, &hide)
                .is_some(),
            "filtered={filtered} 隐藏拖动源音符"
        );

        let mut moved: Vec<Note> = old_notes
            .iter()
            .map(|n| {
                let mut n = *n;
                n.start_tick += 100;
                n.end_tick += 100;
                n
            })
            .collect();
        moved.sort_by_key(|n| n.start_tick);
        set_notes(&mut model, key, moved.clone());
        let edits = vec![IncrementalKeyEdit {
            key,
            old_notes,
            new_notes: moved,
        }];
        assert!(
            cull.apply_note_edits(&device, &queue, &uniform_buf, &model, &tv, &edits, None)
                .is_some(),
            "filtered={filtered} 提交增量编辑"
        );

        let count = model.notes[key as usize].len();
        let raw = read_buf(
            &device,
            &queue,
            cull.raw().buffer(key).expect("raw buffer").inner(),
            count as u64 * inst_size(),
        );
        let insts: &[NoteInstance] = bytemuck::cast_slice(&raw);
        let reference = crate::pianoroll::build_key_notes_cull(
            &model,
            key,
            &empty_hidden,
            if filtered { &tv } else { &[true] },
        );
        assert!(
            insts.iter().all(|n| !n.is_hidden()),
            "filtered={filtered} 不得残留隐藏位: {insts:?}"
        );
        assert_eq!(
            insts,
            reference.as_slice(),
            "filtered={filtered} 应与全量重建一致"
        );
    }
}
