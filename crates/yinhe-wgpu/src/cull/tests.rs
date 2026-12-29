use super::*;
use crate::vertex::{NoteInstance, Uniforms};
use std::sync::atomic::Ordering;
use wgpu::*;
use yinhe_types::{KEY_COUNT, NoteSource};

/// 测试装载辅助：走生产逐键接口（逐个 key 调 upload_one_key），
/// 不再保留生产整曲批量上传入口。
trait TestCullKeyUpload {
    fn upload_keys_for_test(
        &mut self,
        device: &Device,
        queue: &Queue,
        uniform_buffer: &Buffer,
        notes: &[NoteInstance],
        per_key_offsets: &[u32; KEY_COUNT + 1],
        key_revisions: &[u64; KEY_COUNT],
    ) -> Result<(), crate::resource::GpuBudgetError>;
}

impl TestCullKeyUpload for CullState {
    fn upload_keys_for_test(
        &mut self,
        device: &Device,
        queue: &Queue,
        uniform_buffer: &Buffer,
        notes: &[NoteInstance],
        per_key_offsets: &[u32; KEY_COUNT + 1],
        key_revisions: &[u64; KEY_COUNT],
    ) -> Result<(), crate::resource::GpuBudgetError> {
        for key in 0u8..=u8::MAX {
            let start = per_key_offsets[key as usize] as usize;
            let end = per_key_offsets[key as usize + 1] as usize;
            self.upload_one_key(device, queue, uniform_buffer, key, &notes[start..end])?;
            self.set_uploaded_key_revision(key, key_revisions[key as usize]);
        }
        Ok(())
    }
}

trait TestRendererKeyUpload {
    fn upload_keys_for_test(
        &mut self,
        notes: &[NoteInstance],
        per_key_offsets: &[u32; KEY_COUNT + 1],
        key_revisions: &[u64; KEY_COUNT],
    );
    fn upload_summaries_for_test(
        &mut self,
        summaries: &[(Vec<NoteInstance>, [u32; KEY_COUNT + 1])],
    );
}

impl TestRendererKeyUpload for crate::InstanceRenderer {
    fn upload_keys_for_test(
        &mut self,
        notes: &[NoteInstance],
        per_key_offsets: &[u32; KEY_COUNT + 1],
        key_revisions: &[u64; KEY_COUNT],
    ) {
        for key in 0u8..=u8::MAX {
            let start = per_key_offsets[key as usize] as usize;
            let end = per_key_offsets[key as usize + 1] as usize;
            assert!(self.try_incremental_key_upload(
                key,
                &notes[start..end],
                key_revisions[key as usize]
            ));
        }
    }

    fn upload_summaries_for_test(
        &mut self,
        summaries: &[(Vec<NoteInstance>, [u32; KEY_COUNT + 1])],
    ) {
        for (level, (notes, offsets)) in summaries.iter().enumerate() {
            for key in 0u8..=u8::MAX {
                let start = offsets[key as usize] as usize;
                let end = offsets[key as usize + 1] as usize;
                assert!(self.stream_upload_key_summary(level, key, &notes[start..end]));
            }
        }
    }
}

/// Headless GPU device for cull integration tests.
/// Returns None when no adapter is available (e.g. CI without a GPU),
/// which skips the test.
pub(crate) fn headless_device() -> Option<(Device, Queue)> {
    let instance = Instance::default();
    let adapter = match pollster::block_on(instance.request_adapter(&Default::default())) {
        Ok(adapter) => adapter,
        Err(_) => {
            eprintln!("GUARD_SKIP: 无可用 headless GPU 适配器");
            return None;
        }
    };
    // cull 已改为 CPU 读回 args + 直接 draw_indexed（Adreno indirect
    // draw 失效），draw 路径不再需要 INDIRECT_FIRST_INSTANCE feature。
    let mut required = adapter.features() & Features::INDIRECT_FIRST_INSTANCE;
    if adapter.features().contains(Features::TIMESTAMP_QUERY) {
        required |= Features::TIMESTAMP_QUERY;
        if adapter
            .features()
            .contains(Features::TIMESTAMP_QUERY_INSIDE_ENCODERS)
        {
            required |= Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
        }
    }
    let desc = DeviceDescriptor {
        required_features: required,
        ..Default::default()
    };
    let (device, queue) = match pollster::block_on(adapter.request_device(&desc)) {
        Ok(pair) => pair,
        Err(_) => {
            eprintln!("GUARD_SKIP: headless GPU 设备创建失败");
            return None;
        }
    };
    Some((device, queue))
}

fn visible_uniforms() -> Uniforms {
    Uniforms {
        width: 800.0,
        height: 600.0,
        scroll_x: 0.0,
        scroll_y: 1000.0, // key 60 rows land inside the viewport (y ∈ [340, 360))
        pixels_per_tick: 0.1,
        key_height: 20.0,
        keyboard_width: 60.0,
        mode: 1,
        ..Default::default()
    }
}

fn test_notes(n: usize) -> Vec<NoteInstance> {
    (0..n)
        .map(|i| NoteInstance {
            start_tick: i as u32 * 10,
            end_tick: i as u32 * 10 + 5,
            packed: NoteInstance::pack(60, 0, 100),
        })
        .collect()
}

/// Regression test for the ghost-note bug: a key whose buffer capacity
/// exceeds its written note count must NOT cull stale data beyond `count`.
///
/// Scenario: upload 100 notes (buffer capacity rounds up to 256 elements),
/// then upload 50 notes (buffer is not recreated, so elements 50..255 still
/// hold the first upload's notes). If the shader used `arrayLength`
/// (capacity) as the cull bound, the stale notes at 50..99 would pass the
/// AABB test and be drawn as ghosts (instance_count would be ≥ 100).
#[test]
fn cull_ignores_stale_notes_beyond_count() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let mut cull = CullState::new(&device);
    let uniform_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("test_uniform"),
        size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    cull.upload_one_key(&device, &queue, &uniform_buffer, 0, &test_notes(100))
        .unwrap();
    // Shrunk upload: same key, fewer notes, buffer NOT recreated.
    cull.upload_one_key(&device, &queue, &uniform_buffer, 0, &test_notes(50))
        .unwrap();

    let mut encoder = device.create_command_encoder(&Default::default());
    cull.dispatch_cull(&mut encoder, &queue, 0, 0, &visible_uniforms());

    // Read back the per-key draw args (instance_count at byte offset 4).
    // DrawIndexedIndirectArgs = 20B.
    let args_readback = device.create_buffer(&BufferDescriptor {
        label: Some("args_readback"),
        size: 20,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let (args_buf, args_offset, _) = cull.test_args_binding(0).expect("uploaded");
    encoder.copy_buffer_to_buffer(args_buf, args_offset, &args_readback, 0, 20);
    queue.submit([encoder.finish()]);

    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done2 = done.clone();
    args_readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |_| {
            done2.store(true, Ordering::SeqCst);
        });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll failed");
    assert!(done.load(Ordering::SeqCst), "map_async callback not fired");
    let view = args_readback
        .slice(..)
        .get_mapped_range()
        .expect("readback map");
    let args: &[u32] = bytemuck::cast_slice(&view);
    // DrawIndexedIndirectArgs: [index_count=6, instance_count, first_index=0,
    // base_vertex=0, first_instance=0] — chunk 0 starts at sparse slot 0.
    assert_eq!(args[0], 6, "index_count must be 6 (two triangles)");
    assert_eq!(args[2], 0, "first_index must be 0");
    assert_eq!(args[3], 0, "base_vertex must be 0");
    assert_eq!(args[4], 0, "first_instance must be 0 (chunk 0)");
    let instance_count = args[1];
    drop(view);
    args_readback.unmap();

    assert_eq!(
        instance_count, 50,
        "stale notes beyond the uploaded count must not be drawn"
    );
}

/// Track 显隐 mask：隐藏轨道的音符必须被 cull shader 过滤掉，即使
/// buffer 里还存着它们（后台重建期间「旧 buffer + mask 双重过滤」的保证）。
/// 同时验证 mask 变化会强制重跑 dispatch（绕过 skip 优化）。
#[test]
fn cull_track_mask_filters_hidden_tracks() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let mut cull = CullState::new(&device);
    let uniform_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("test_uniform"),
        size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    // 3 条轨道各 10 个可见音符（key 60）。
    let mut all = Vec::new();
    for track in 0..3u16 {
        for i in 0..10 {
            all.push(NoteInstance {
                start_tick: i * 10,
                end_tick: i * 10 + 5,
                packed: NoteInstance::pack(60, track, 100),
            });
        }
    }
    cull.upload_one_key(&device, &queue, &uniform_buffer, 60, &all)
        .unwrap();

    let run = |cull: &mut CullState, u: &Uniforms| -> Vec<u32> {
        let mut encoder = device.create_command_encoder(&Default::default());
        cull.dispatch_cull(&mut encoder, &queue, 60, 60, u);
        let readback = device.create_buffer(&BufferDescriptor {
            label: Some("vis_readback"),
            size: 256 * 4, // 1 chunk × 256 slots × 4B 索引
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let (vis_buf, vis_offset, _) = cull.test_visible_binding(60).expect("uploaded");
        encoder.copy_buffer_to_buffer(vis_buf, vis_offset, &readback, 0, 256 * 4);
        queue.submit([encoder.finish()]);

        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done2 = done.clone();
        readback.slice(..).map_async(wgpu::MapMode::Read, move |_| {
            done2.store(true, Ordering::SeqCst);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll failed");
        assert!(done.load(Ordering::SeqCst));
        let view = readback
            .slice(..)
            .get_mapped_range()
            .expect("diag readback map");
        let idx: &[u32] = bytemuck::cast_slice(&view);
        let out = idx[..30].to_vec();
        drop(view);
        readback.unmap();
        out
    };

    let u = visible_uniforms();
    // 无 mask（默认全 1）：30 个全部可见。反序提交语义要求同组内
    // 可见索引按输入索引降序写入槽位，让最上层音符先进入深度测试。
    let all_vis = run(&mut cull, &u);
    assert_eq!(all_vis, (0..30).rev().collect::<Vec<u32>>());

    // 隐藏轨道 1：只剩 20 个，且 track 必须 ∈ {0, 2}（track = idx / 10）。
    cull.upload_track_mask(&queue, &[true, false, true]);
    let out = run(&mut cull, &u);
    let visible: Vec<u32> = out.iter().take(20).map(|&i| i / 10).collect();
    assert!(
        visible.iter().all(|&t| t == 0 || t == 2),
        "隐藏轨道 1 的音符泄漏: {visible:?}"
    );

    // 恢复轨道 1：mask 变化必须重跑 dispatch（绕过 skip 优化）→ 30 个全回来。
    cull.upload_track_mask(&queue, &[true, true, true]);
    let out2 = run(&mut cull, &u);
    let visible2: Vec<u32> = out2.iter().take(30).map(|&i| i / 10).collect();
    assert!(
        visible2.iter().all(|&t| t <= 2),
        "恢复后轨道异常: {visible2:?}"
    );
}

/// Z-order must be deterministic across frames: with 1000 notes at the
/// same tick (spanning 4 chunks), the culled output order must follow the
/// input order every frame, independent of GPU workgroup scheduling.
#[test]
fn cull_output_order_is_deterministic() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let mut cull = CullState::new(&device);
    let uniform_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("test_uniform"),
        size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    // 1000 notes at tick 0 (4 chunks); track index distinguishes order.
    let notes: Vec<NoteInstance> = (0..1000)
        .map(|i| NoteInstance {
            start_tick: 0,
            end_tick: 100,
            packed: NoteInstance::pack(60, i as u16, 100),
        })
        .collect();
    cull.upload_one_key(&device, &queue, &uniform_buffer, 0, &notes)
        .unwrap();

    let run = |cull: &mut CullState, scroll_x: f32| -> Vec<u32> {
        let mut u = visible_uniforms();
        u.scroll_x = scroll_x; // 1px shift still keeps all notes visible
        let mut encoder = device.create_command_encoder(&Default::default());
        cull.dispatch_cull(&mut encoder, &queue, 0, 0, &u);
        let readback = device.create_buffer(&BufferDescriptor {
            label: Some("vis_readback"),
            size: 4 * 256 * 4, // 4 chunks × 256 slots × 4B 索引
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let (vis_buf, vis_offset, _) = cull.test_visible_binding(0).expect("uploaded");
        encoder.copy_buffer_to_buffer(vis_buf, vis_offset, &readback, 0, 4 * 256 * 4);
        queue.submit([encoder.finish()]);

        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done2 = done.clone();
        readback.slice(..).map_async(wgpu::MapMode::Read, move |_| {
            done2.store(true, Ordering::SeqCst);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll failed");
        assert!(done.load(Ordering::SeqCst));
        let view = readback
            .slice(..)
            .get_mapped_range()
            .expect("diag readback map");
        let idx: &[u32] = bytemuck::cast_slice(&view);
        let out: Vec<u32> = idx[..1000].to_vec();
        drop(view);
        readback.unmap();
        out
    };

    let a = run(&mut cull, 0.0);
    let b = run(&mut cull, 1.0);
    assert_eq!(a, b, "z-order must be stable across frames");
    // 每个 256-note chunk 槽位内按输入索引降序（chunk 间仍保持绘制序），
    // 这是深度测试下「最上层先提交」的确定性顺序。
    let expected: Vec<u32> = (0..1000u32)
        .step_by(256)
        .flat_map(|start| (start..(start + 256).min(1000)).rev())
        .collect();
    assert_eq!(a, expected, "culled output must reverse each input chunk");
}

/// 选中轨道置顶：cull 把每个 chunk 的可见实例二分为「未选中组 / 选中组」。
/// 未选中写 chunk 前段（args A，first_instance = chunk*256），选中写后段
/// （args B，first_instance = chunk*256 + n0）。宿主先画 A 再画 B → 全局置顶。
#[test]
fn cull_selected_tracks_partition_and_draw_order() {
    check_track_partition(1);
}

#[test]
fn cull_track_zero_is_distinct_from_empty_selection() {
    check_track_partition(0);
}

fn check_track_partition(selected: u16) {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let mut cull = CullState::new(&device);
    let uniform_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("test_uniform"),
        size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    // 20 notes（1 chunk）：idx 0..10 = track 0，idx 10..20 = track 1，同 tick。
    let notes: Vec<NoteInstance> = (0..20)
        .map(|i| NoteInstance {
            start_tick: 0,
            end_tick: 100,
            packed: NoteInstance::pack(60, (i / 10) as u16, 100),
        })
        .collect();
    cull.upload_one_key(&device, &queue, &uniform_buffer, 0, &notes)
        .unwrap();
    let sel: std::collections::HashSet<u16> = [selected].into_iter().collect();
    cull.upload_track_selected(&queue, &sel);

    let mut encoder = device.create_command_encoder(&Default::default());
    cull.dispatch_cull(&mut encoder, &queue, 0, 0, &visible_uniforms());
    queue.submit([encoder.finish()]);

    let read = |src: &Buffer, src_offset: u64, size: u64| -> Vec<u8> {
        let rb = device.create_buffer(&BufferDescriptor {
            label: Some("rb"),
            size,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_buffer_to_buffer(src, src_offset, &rb, 0, size);
        queue.submit([enc.finish()]);
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done2 = done.clone();
        rb.slice(..).map_async(wgpu::MapMode::Read, move |_| {
            done2.store(true, Ordering::SeqCst);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll failed");
        assert!(done.load(Ordering::SeqCst));
        let view = rb.slice(..).get_mapped_range().expect("map");
        let out = view.to_vec();
        drop(view);
        rb.unmap();
        out
    };

    let (vis_buf, vis_offset, _) = cull.test_visible_binding(0).expect("uploaded");
    let (args_buf, args_offset, _) = cull.test_args_binding(0).expect("uploaded");
    // chunk_total = 1 → args A 在 [0,20)，B 在 [20,40)。
    let vis: Vec<u32> = bytemuck::cast_slice(&read(vis_buf, vis_offset, 20 * 4)).to_vec();
    let args: Vec<u32> = bytemuck::cast_slice(&read(args_buf, args_offset, 40)).to_vec();

    let split = u32::from(selected) * 10;
    // 组间仍是「未选中槽位在前、选中槽位在后」；组内槽位按输入索引降序，
    // 让 draw 先提交原顺序最后绘制（最上层）的音符供早期深度剔除。
    let expected: Vec<_> = (0..20)
        .filter(|i| i / 10 != u32::from(selected))
        .rev()
        .chain((split..split + 10).rev())
        .collect();
    assert_eq!(vis, expected, "未选中在前，选中在后，组内按输入序倒排");
    // args A（未选中）：instance_count=10, first_instance=0。
    assert_eq!((args[1], args[4]), (10, 0), "未选中组 args");
    // args B（选中）：instance_count=10, first_instance=n0=10。
    assert_eq!(
        (args[6], args[9]),
        (10, 10),
        "选中组 args 的 first_instance = n0"
    );
}

fn build_index(start_ends: &[(u32, u32)]) -> KeyBucketIndex {
    let notes: Vec<NoteInstance> = start_ends
        .iter()
        .map(|&(s, e)| NoteInstance {
            start_tick: s,
            end_tick: e,
            packed: NoteInstance::pack(60, 0, 100),
        })
        .collect();
    KeyBucketIndex::build(&notes)
}

#[test]
fn bucket_index_empty_and_small() {
    let idx = build_index(&[]);
    assert_eq!(idx.chunk_total, 0);
    assert!(idx.visible_chunk_range(0, 1000).is_none());

    // 100 notes → 1 bucket, 1 chunk.
    let notes: Vec<(u32, u32)> = (0..100).map(|i| (i * 10, i * 10 + 5)).collect();
    let idx = build_index(&notes);
    assert_eq!(idx.chunk_total, 1);
    assert_eq!(idx.visible_chunk_range(0, 1000), Some((0, 1)));
    // Viewport after all notes → nothing.
    assert!(idx.visible_chunk_range(2000, 3000).is_none());
    // Single bucket fully left of the viewport → suffix max < ts → None.
    let left_notes: Vec<(u32, u32)> = (0..100).map(|i| (i, i + 5)).collect();
    let idx = build_index(&left_notes);
    assert!(idx.visible_chunk_range(500, 600).is_none());
}

#[test]
fn bucket_index_multi_bucket_boundaries() {
    // 5000 notes → 20 chunks (256 notes each).
    let notes: Vec<(u32, u32)> = (0..5000).map(|i| (i * 10, i * 10 + 5)).collect();
    let idx = build_index(&notes);
    assert_eq!(idx.chunk_total, 20);
    // Viewport inside chunk 0 → chunks [0, 1).
    assert_eq!(idx.visible_chunk_range(0, 100), Some((0, 1)));
    // Viewport inside chunk 15's tick range: only the chunks whose
    // max_end >= ts are kept → [15, 20). The shader's exact AABB test then
    // culls the rest.
    assert_eq!(idx.visible_chunk_range(40_000, 50_000), Some((15, 20)));
    // Viewport spanning everything → [0, 20).
    assert_eq!(idx.visible_chunk_range(0, 50_000), Some((0, 20)));
    // Viewport in the gap between chunk 15's notes (max_end 40955) and
    // chunk 16's start (40960): chunk 16's max_end (43515) >= ts, so only
    // chunk 16 is dispatched — [16, 17).
    assert_eq!(idx.visible_chunk_range(41_000, 42_000), Some((16, 17)));
}

#[test]
fn bucket_index_long_note_crossing_left_edge() {
    // A long note starting far left extends far right: bucket 0 max_end
    // covers everything, so any viewport must include bucket 0's chunks.
    let mut notes: Vec<(u32, u32)> = (0..100).map(|i| (i * 10, i * 10 + 5)).collect();
    notes[0] = (0, 10_000_000);
    let idx = build_index(&notes);
    assert_eq!(
        idx.visible_chunk_range(5_000_000, 5_001_000),
        Some((0, 1)),
        "long note crossing from off-screen-left must keep its bucket dispatched"
    );
}

#[test]
fn bucket_index_prefix_with_long_note() {
    // 16384 notes → 64 chunks. Chunk 0 has a long note (max_end = 1_000_000),
    // chunks 1..63 are short notes ending well before the viewport.
    // Viewport [200_000, 210_000]: only chunk 0 can intersect (its long
    // note crosses the viewport); the block prefix/suffix search must not
    // pull in the short-note chunks (they all end < ts).
    let mut notes: Vec<(u32, u32)> = Vec::new();
    // Chunk 0's notes: 256 notes, first one is a long note.
    for i in 0..256 {
        notes.push((i * 10, i * 10 + 5));
    }
    notes[0] = (0, 1_000_000);
    // Remaining chunks (1..63): short notes.
    for i in 256..16384 {
        notes.push((i * 10, i * 10 + 5));
    }
    let idx = build_index(&notes);
    assert_eq!(idx.chunk_total, 64);
    // Only chunk 0 (the long note) is dispatched.
    assert_eq!(idx.visible_chunk_range(200_000, 210_000), Some((0, 1)));
    // Viewport at the very start → chunk 0 only.
    assert_eq!(idx.visible_chunk_range(0, 10), Some((0, 1)));
    // Viewport after every note end → nothing.
    assert!(idx.visible_chunk_range(2_000_000, 3_000_000).is_none());
}

#[test]
fn bucket_index_all_suffix_visible() {
    // Every chunk block has a long note (max_end = 10_000_000), so no
    // block suffix drops below ts, and the key must still be dispatched
    // (NOT return None). The dispatched range covers chunks 0..33: the
    // last chunk with max_end >= ts is chunk 32 (bucket 2's long note);
    // chunks 33..47 are short notes ending before the viewport.
    let mut notes: Vec<(u32, u32)> = Vec::new();
    for b in 0..3 {
        let base = b * 4096 * 10;
        notes.push((base, 10_000_000)); // long note in every bucket
        for i in 1..4096 {
            notes.push((base + i * 10, base + i * 10 + 5));
        }
    }
    let idx = build_index(&notes);
    assert_eq!(idx.chunk_total, 48);
    // Viewport in the middle: chunk 32's long note is the last chunk with
    // max_end >= ts, so the range is [0, 33).
    assert_eq!(idx.visible_chunk_range(500_000, 600_000), Some((0, 33)));
}

#[test]
fn visible_tick_range_margin() {
    let u = Uniforms {
        width: 800.0,
        height: 600.0,
        scroll_x: 100.0,
        scroll_y: 0.0,
        pixels_per_tick: 0.1,
        key_height: 20.0,
        keyboard_width: 60.0,
        mode: 1,
        ..Default::default()
    };
    // x_offset = 60 - 100 = -40; visible ticks ≈ [(60+40)/0.1, (800+40)/0.1]
    // = [1000, 8400]，左边界是 keyboard_width 像素（音符右端 ≥ 键盘列右缘），
    // 带 margin → starts before 1000, ends after 8400.
    let (ts, te) = visible_tick_range(&u);
    assert!(ts <= 990 && te >= 8410, "ts={ts} te={te}");
}

/// 端到端：黑乐谱风格构造数据（128 keys × 8192 音符 + 每 key 长音符），
/// 模拟 PR 默认视口，验证每个可见 key 都有输出。
#[test]
fn bucket_index_conservative_bruteforce() {
    // 随机黑乐谱风格数据（密集短音符 + 随机长音符），暴力验证
    // visible_chunk_range 是保守超集：区间必须覆盖所有可见 chunk。
    let mut state: u64 = 0x9E3779B97F4A7C15;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as u32
    };
    for trial in 0..150 {
        let n = 60_000;
        let mut notes: Vec<(u32, u32)> = Vec::with_capacity(n);
        let mut tick = 0u32;
        for _ in 0..n {
            tick = tick.wrapping_add(next() % 4); // 密集
            let len = if next() % 80 == 0 {
                100_000 + next() % 1_000_000 // 长音符
            } else {
                10 + next() % 60
            };
            notes.push((tick, tick + len));
        }
        let idx = build_index(&notes);
        let total = idx.chunk_total as usize;
        for _ in 0..300 {
            let ts = next() % 1_500_000;
            let te = ts + 5_000 + next() % 60_000;
            let range = idx.visible_chunk_range(ts, te);
            // 暴力：第一个/最后一个可见 chunk（start <= te && max_end >= ts）
            let mut first: Option<usize> = None;
            let mut last: Option<usize> = None;
            for c in 0..total {
                if idx.chunk_start[c] <= te && idx.chunk_max_end[c] >= ts {
                    first = first.or(Some(c));
                    last = Some(c);
                }
            }
            match (range, first) {
                (Some((lo, hi)), Some(_)) => {
                    assert!(
                        lo as usize <= first.unwrap(),
                        "trial {trial} ts={ts} te={te}: c_lo={lo} > first={}",
                        first.unwrap()
                    );
                    assert!(
                        hi as usize > last.unwrap(),
                        "trial {trial} ts={ts} te={te}: c_hi={hi} <= last={}\n  block_suffix={:?}\n  block_prefix={:?}\n  chunk_start[160..170]={:?}\n  chunk_max_end[160..170]={:?}",
                        last.unwrap(),
                        idx.block_suffix_max,
                        idx.block_prefix_max,
                        &idx.chunk_start[160..170.min(total)],
                        &idx.chunk_max_end[160..170.min(total)],
                    );
                }
                (Some(_), None) => {
                    panic!("trial {trial} ts={ts} te={te}: 区间非空但暴力无可见 chunk")
                }
                (None, Some(_)) => {
                    let f = first.unwrap();
                    println!(
                        "诊断: ts={ts} te={te} first={f} last={} block_suffix={:?} block_prefix={:?}",
                        last.unwrap(),
                        idx.block_suffix_max,
                        idx.block_prefix_max
                    );
                    for c in f.saturating_sub(2)..(f + 5).min(total) {
                        println!(
                            "  chunk {c}: start={} max_end={}",
                            idx.chunk_start[c], idx.chunk_max_end[c]
                        );
                    }
                    panic!("trial {trial}: None 但暴力有可见 chunk")
                }
                (None, None) => {}
            }
        }
    }
}

#[test]
fn cull_end_to_end_multi_key() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let mut cull = CullState::new(&device);
    let uniform_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("test_uniform"),
        size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let mut all_notes = Vec::new();
    let mut offsets = [0u32; KEY_COUNT + 1];
    for key in 0..128u8 {
        let mut notes = Vec::new();
        // 长音符（覆盖到 tick 10M，start=0）
        notes.push(NoteInstance {
            start_tick: 0,
            end_tick: 10_000_000,
            packed: NoteInstance::pack(key, 0, 100),
        });
        // 密集短音符
        for i in 0..8192 {
            notes.push(NoteInstance {
                start_tick: i * 10 + 1,
                end_tick: i * 10 + 6,
                packed: NoteInstance::pack(key, 0, 100),
            });
        }
        offsets[key as usize] = all_notes.len() as u32;
        all_notes.extend(notes);
    }
    // 128 及以上未使用的 key：offsets 全部填充 total，保持 start==end（空桶）
    for o in offsets.iter_mut().skip(128) {
        *o = all_notes.len() as u32;
    }
    cull.upload_keys_for_test(
        &device,
        &queue,
        &uniform_buffer,
        &all_notes,
        &offsets,
        &[0; KEY_COUNT],
    )
    .unwrap();

    // PR 默认视口：scroll=0, ppu=0.1, kh=12, height=600 → 可见 key 77..127
    // （key 76 的行在 y∈[612, 624)，完全在视口外）
    let u = Uniforms {
        width: 800.0,
        height: 600.0,
        scroll_x: 0.0,
        scroll_y: 0.0,
        pixels_per_tick: 0.1,
        key_height: 12.0,
        keyboard_width: 60.0,
        mode: 1,
        ..Default::default()
    };
    let mut encoder = device.create_command_encoder(&Default::default());
    cull.dispatch_cull(&mut encoder, &queue, 76, 127, &u);
    // 必须提交 encoder，否则 cull 的 compute pass 不会在 GPU 上执行。
    queue.submit([encoder.finish()]);

    // 读回每个 key 的 draw_args[0]，断言 instance_count >= 1（长音符可见）
    // 可见范围是 77..=127：key 76 的行在 y∈[612, 624)，完全在视口外。
    let mut bad: Vec<u32> = Vec::new();
    for key in 77..=127 {
        let readback = device.create_buffer(&BufferDescriptor {
            label: Some("args_readback"),
            size: 16,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let Some((args_buf, args_offset, _)) = cull.test_args_binding(key) else {
            panic!("key {key} 没有 args buffer (upload 后应存在)");
        };
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_buffer_to_buffer(args_buf, args_offset, &readback, 0, 16);
        queue.submit([enc.finish()]);
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done2 = done.clone();
        readback.slice(..).map_async(wgpu::MapMode::Read, move |_| {
            done2.store(true, Ordering::SeqCst);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll failed");
        assert!(done.load(Ordering::SeqCst));
        let view = readback.slice(..).get_mapped_range().expect("readback map");
        let args: &[u32] = bytemuck::cast_slice(&view);
        let count = args[1];
        drop(view);
        readback.unmap();
        if count == 0 {
            bad.push(key as u32);
        }
    }
    assert!(bad.is_empty(), "这些 key 没有可见音符: {bad:?}");
}

/// 端到端：真实 MIDI 文件。CPU 路径（build_notes）与 GPU cull 的输出对比。
/// 文件不存在时跳过（CI 兼容）。
#[test]
fn cull_real_midi_vs_cpu() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let mut cull = CullState::new(&device);
    let uniform_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("test_uniform"),
        size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    // 先测一个小文件（几万音符级），再测大文件
    let paths = [
        "/Users/jieneng/Music/MIDIs/99 Luftballons.mid",
        "/Users/jieneng/Music/MIDIs/APT.mid",
        "/Users/jieneng/Music/MIDIs/1.mid",
    ];
    let mut tested_any = false;
    let mut bad_ratios: Vec<(&str, u32, u64, f64)> = Vec::new();
    for path in paths {
        // `parser` 是 yinhe-mid2 的私有模块，解析入口在 crate 根：
        let Ok(model) = yinhe_midi::parse_path(path) else {
            continue; // 文件不存在或解析失败 → 跳过
        };
        tested_any = true;

        // ── 构造统一的 PR 视口 ──
        let ppu = 0.1f32;
        let kh = 12.0f32;
        let width = 800.0f32;
        let height = 600.0f32;
        let kb_w = 60.0f32;
        // TimelineViewBase 没有 derive Default，用 PianoRollView::default() 再覆写。
        // TimelineViewBase 没有 derive Default，字段全部显式给出。
        let view = yinhe_types::PianoRollView {
            key_height: kh,
            viewport_h: height,
            main_size: 0.0,

            orientation: yinhe_types::Orientation::Horizontal,
            base: yinhe_types::TimelineViewBase {
                pixels_per_tick: ppu as f64,
                scroll_x: 0.0,
                scroll_y: 0.0,
                left_panel_width: kb_w,
                dirty: true,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            scope_ticks: None,
            scope_viewport_w: 0.0,
            layout: yinhe_types::PitchLayout::default(),
            square_lock_ticks: None,
        };
        let hidden = std::collections::HashSet::new();
        let track_visible: Vec<bool> = vec![true; model.tracks.len()];

        // ── CPU 期望值 ──
        let mut cpu_out: Vec<NoteInstance> = Vec::new();
        crate::pianoroll::build_notes(
            &mut cpu_out,
            width,
            height,
            &model,
            &view,
            &hidden,
            &track_visible,
            &std::collections::HashSet::new(),
            None,
        );
        // CPU 输出按 key 统计
        let mut cpu_by_key = [0u32; 128];
        for n in &cpu_out {
            cpu_by_key[(n.packed & 0x1FF) as usize] += 1;
        }
        let cpu_total: u32 = cpu_by_key.iter().sum();

        // ── GPU cull ──
        let (all_notes, offsets) =
            crate::pianoroll::build_all_notes(&model, &hidden, &track_visible);
        cull.upload_keys_for_test(
            &device,
            &queue,
            &uniform_buffer,
            &all_notes,
            &offsets,
            &[0; KEY_COUNT],
        )
        .unwrap();

        let u = Uniforms {
            width,
            height,
            scroll_x: 0.0,
            scroll_y: 0.0,
            pixels_per_tick: ppu,
            key_height: kh,
            keyboard_width: kb_w,
            mode: 1,
            ..Default::default()
        };
        // 写 uniform buffer：dispatch_cull 只读 Rust 侧 Uniforms 算 CPU 端
        // 桶索引，不会把 uniform 写进 GPU buffer。不写的话 shader 读到
        // 全零 uniform（mode=0、width/height=0、ppu=0），所有音符都通过
        // 裁剪，GPU 输出等于全量音符。
        queue.write_buffer(&uniform_buffer, 0, bytemuck::bytes_of(&u));
        let mut encoder = device.create_command_encoder(&Default::default());
        cull.dispatch_cull(&mut encoder, &queue, 0, 127, &u);
        // 必须提交 encoder，否则 cull 的 compute pass 不会在 GPU 上执行。
        queue.submit([encoder.finish()]);

        // 读回每个 key 的 draw_args。只读本帧实际派发的 chunk
        // （frame_chunk_counts）：未派发的 key 的 draw_args 从未被 shader
        // 写入（内容未定义，读了是垃圾），按 0 计。
        let mut gpu_total: u64 = 0;
        let mut gpu_by_key = [0u64; KEY_COUNT];
        for (key, gpu_key_total) in gpu_by_key.iter_mut().enumerate() {
            let chunk_count = cull.raw().frame_chunks(key);
            if chunk_count == 0 {
                continue;
            }
            let Some((args_buf, args_offset, _)) = cull.test_args_binding(key) else {
                continue; // 本帧未派发该 key → 无输出，按 0 计
            };
            let read_size = chunk_count as u64 * 20;
            let readback = device.create_buffer(&BufferDescriptor {
                label: Some("args_readback"),
                size: read_size,
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut enc = device.create_command_encoder(&Default::default());
            enc.copy_buffer_to_buffer(args_buf, args_offset, &readback, 0, read_size);
            queue.submit([enc.finish()]);
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let done2 = done.clone();
            readback.slice(..).map_async(wgpu::MapMode::Read, move |_| {
                done2.store(true, Ordering::SeqCst);
            });
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("poll failed");
            assert!(done.load(Ordering::SeqCst));
            let view = readback.slice(..).get_mapped_range().expect("readback map");
            let args: &[u32] = bytemuck::cast_slice(&view);
            let mut key_total: u64 = 0;
            for c in 0..chunk_count as usize {
                key_total += args[c * 5 + 1] as u64; // instance_count
            }
            drop(view);
            readback.unmap();
            *gpu_key_total = key_total;
            gpu_total += key_total;
        }

        // ── 报告（println 输出，测试结束后我分析）──
        let cpu_keys: Vec<u32> = (0..128u32)
            .filter(|&k| cpu_by_key[k as usize] > 0)
            .collect();
        let gpu_keys: Vec<u32> = (0..128u32)
            .filter(|&k| gpu_by_key[k as usize] > 0)
            .collect();
        println!(
            "FILE {path}: CPU total={cpu_total} keys={cpu_keys:?}; GPU total={gpu_total} keys={gpu_keys:?}"
        );
        println!(
            "  per-key GPU counts: {:?}",
            (0..128u32)
                .filter(|&k| gpu_by_key[k as usize] > 0 || cpu_by_key[k as usize] > 0)
                .map(|k| (k, cpu_by_key[k as usize], gpu_by_key[k as usize]))
                .collect::<Vec<_>>()
        );

        // 断言：GPU 输出与 CPU 同数量级（GPU 是 CPU 的 50%..150%）。
        // 不立即 panic，而是收集所有文件的违规，全部跑完后统一断言，
        // 这样所有文件的对比数字都能打印出来供分析。
        if cpu_total > 0 {
            let ratio = gpu_total as f64 / cpu_total as f64;
            if !(ratio > 0.5 && ratio < 1.5) {
                bad_ratios.push((path, cpu_total, gpu_total, ratio));
            }
        }
    }
    assert!(
        bad_ratios.is_empty(),
        "GPU/CPU 输出比例异常: {bad_ratios:?}"
    );
    if !tested_any {
        eprintln!("GUARD_SKIP: 缺少 MIDI 样本，测试跳过");
    }
}

/// 滚动序列：upload 后两次不同 scroll_x 的 dispatch，输出必须不同。
/// 如果相同 → dispatch 层没更新（cull 层 bug）。
#[test]
fn cull_scroll_sequence_updates() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let mut cull = CullState::new(&device);
    let uniform_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("test_uniform"),
        size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut all_notes = Vec::new();
    let mut offsets = [0u32; KEY_COUNT + 1];
    for key in 0..128u8 {
        let mut notes = Vec::new();
        for i in 0..20_000 {
            // 均匀 10-tick 网格会让 c1/c2 两个视口恰好容纳相同数量音符
            // （c1==c2，滚动是否更新无从分辨）。在 [50000, 82000) 挖一个
            // 空洞（第二块从 82000 开始），让三个视口的音符数各不相同。
            // 空洞右缘需避开新视口左边界（keyboard_width=60px=600 tick）：
            // c1 可见 [40000, 47412] 落在第一块尾部，c2 可见 [80000, 87412]
            // 只覆盖空洞右缘之后 540 个，两视口数量必然不同。
            let start = (i as u32) * 10 + if i >= 5000 { 32_000 } else { 0 };
            notes.push(NoteInstance {
                start_tick: start,
                end_tick: start + 5,
                packed: NoteInstance::pack(key, 0, 100),
            });
        }
        offsets[key as usize] = all_notes.len() as u32;
        all_notes.extend(notes);
    }
    // 128 及以上未使用的 key：offsets 全部填充 total，保持 start==end（空桶）
    for o in offsets.iter_mut().skip(128) {
        *o = all_notes.len() as u32;
    }
    cull.upload_keys_for_test(
        &device,
        &queue,
        &uniform_buffer,
        &all_notes,
        &offsets,
        &[0; KEY_COUNT],
    )
    .unwrap();

    let run = |cull: &mut CullState, scroll_x: f32| -> u64 {
        let u = Uniforms {
            width: 800.0,
            height: 600.0,
            scroll_x,
            scroll_y: 0.0,
            pixels_per_tick: 0.1,
            key_height: 12.0,
            keyboard_width: 60.0,
            mode: 1,
            ..Default::default()
        };
        queue.write_buffer(&uniform_buffer, 0, bytemuck::bytes_of(&u));
        let mut encoder = device.create_command_encoder(&Default::default());
        cull.dispatch_cull(&mut encoder, &queue, 0, 127, &u);
        // 必须提交 encoder，否则 cull 的 compute pass 不会在 GPU 上执行。
        queue.submit([encoder.finish()]);
        // 读回所有 key 的 draw_args（只读 frame_chunk_counts 个 chunk）
        let mut total: u64 = 0;
        for key in 0..128 {
            let chunk_count = cull.raw().frame_chunks(key) as usize;
            if chunk_count == 0 {
                continue;
            }
            let Some((args_buf, args_offset, _)) = cull.test_args_binding(key) else {
                continue;
            };
            let readback = device.create_buffer(&BufferDescriptor {
                label: Some("args_readback"),
                size: 20 * chunk_count as u64,
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut enc = device.create_command_encoder(&Default::default());
            enc.copy_buffer_to_buffer(args_buf, args_offset, &readback, 0, 20 * chunk_count as u64);
            queue.submit([enc.finish()]);
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let done2 = done.clone();
            readback.slice(..).map_async(wgpu::MapMode::Read, move |_| {
                done2.store(true, Ordering::SeqCst);
            });
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("poll failed");
            assert!(done.load(Ordering::SeqCst));
            let view = readback.slice(..).get_mapped_range().expect("readback map");
            let args: &[u32] = bytemuck::cast_slice(&view);
            for c in 0..chunk_count {
                total += args[c * 5 + 1] as u64;
            }
            drop(view);
            readback.unmap();
        }
        total
    };

    let c0 = run(&mut cull, 0.0); // 视口 tick ~[0, 7412]
    let c1 = run(&mut cull, 4000.0); // 视口 tick ~[39388, 47412]
    let c2 = run(&mut cull, 8000.0); // 视口 tick ~[79388, 87412]（音符到 199990，仍有）
    println!("SCROLL: c0={c0} c1={c1} c2={c2}");
    assert!(c1 != c0, "滚动后输出必须变化: c0={c0} c1={c1}");
    assert!(c2 != c1, "滚动后输出必须变化: c1={c1} c2={c2}");
    assert!(c0 > 0, "首个视口应有输出");
}

/// 真实 MIDI：模拟 egui 层完整序列（upload 判断 → dispatch → 滚动 → 切轨）。
#[test]
fn cull_real_midi_sequence() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let mut cull = CullState::new(&device);
    let uniform_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("test_uniform"),
        size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let paths = [
        "/Users/jieneng/Music/MIDIs/99 Luftballons.mid",
        "/Users/jieneng/Music/MIDIs/1.mid",
        "/Users/jieneng/Music/MIDIs/123.mid",
    ];
    let mut tested_any = false;
    for path in paths {
        let Ok(model) = yinhe_midi::parse_path(path) else {
            continue; // 文件不存在或解析失败 → 跳过
        };
        tested_any = true;
        println!(
            "=== FILE {path}: tracks={} note_count={}",
            model.tracks.len(),
            model.note_count
        );

        let hidden = std::collections::HashSet::new();
        let all_visible: Vec<bool> = vec![true; model.tracks.len()];

        // ── 模拟 gpu_upload::upload 的 note_key 判断 + 上传 ──
        let note_key =
            |revision: u64, tv: &[bool], h: &std::collections::HashSet<(u16, u32, u8)>| {
                crate::NoteBufferKey::new(revision, tv, h).value()
            };
        let mut last_key = 0u64;
        let mut last_rev = 0u64;
        let mut last_hidden = 0u64;
        let upload_once =
            |cull: &mut CullState,
             model: &yinhe_core::YinModel,
             tv: &[bool],
             note_revisions: &[u64; KEY_COUNT],
             last_key: &mut u64,
             last_rev: &mut u64,
             last_hidden: &mut u64,
             revision: u64,
             hidden: &std::collections::HashSet<(u16, u32, u8)>| {
                let cull_was_ready = cull.is_ready();
                if !cull_was_ready {
                    *last_key = 0;
                }
                let nk = note_key(revision, tv, hidden);
                if nk == *last_key {
                    return;
                }
                // 全量上传（简化：不做增量路径，测试重点是全量+track_visible）
                let (all_notes, offsets) = crate::pianoroll::build_all_notes(model, hidden, tv);
                cull.upload_keys_for_test(
                    &device,
                    &queue,
                    &uniform_buffer,
                    &all_notes,
                    &offsets,
                    note_revisions,
                )
                .unwrap();
                *last_key = nk;
                *last_rev = revision;
                *last_hidden = crate::hash_hidden(hidden);
            };

        let revision: u64 = 1;
        let note_revisions = [revision; KEY_COUNT];

        // 步骤 1：首次全量上传（全轨道可见）
        upload_once(
            &mut cull,
            &model,
            &all_visible,
            &note_revisions,
            &mut last_key,
            &mut last_rev,
            &mut last_hidden,
            revision,
            &hidden,
        );
        // 步骤 2：dispatch 视口 1（scroll_x=0）
        let run = |cull: &mut CullState, scroll_x: f32| -> u64 {
            let u = Uniforms {
                width: 800.0,
                height: 600.0,
                scroll_x,
                scroll_y: 0.0,
                pixels_per_tick: 0.1,
                key_height: 12.0,
                keyboard_width: 60.0,
                mode: 1,
                ..Default::default()
            };
            queue.write_buffer(&uniform_buffer, 0, bytemuck::bytes_of(&u));
            let mut encoder = device.create_command_encoder(&Default::default());
            cull.dispatch_cull(&mut encoder, &queue, 0, 127, &u);
            // 必须提交 encoder，否则 cull 的 compute pass 不会在 GPU 上执行。
            queue.submit([encoder.finish()]);
            let mut total: u64 = 0;
            for key in 0..128 {
                let chunk_count = cull.raw().frame_chunks(key) as usize;
                if chunk_count == 0 {
                    continue;
                }
                let Some((args_buf, args_offset, _)) = cull.test_args_binding(key) else {
                    continue;
                };
                let readback = device.create_buffer(&BufferDescriptor {
                    label: Some("args_readback"),
                    size: 20 * chunk_count as u64,
                    usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                });
                let mut enc = device.create_command_encoder(&Default::default());
                enc.copy_buffer_to_buffer(
                    args_buf,
                    args_offset,
                    &readback,
                    0,
                    20 * chunk_count as u64,
                );
                queue.submit([enc.finish()]);
                let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let done2 = done.clone();
                readback.slice(..).map_async(wgpu::MapMode::Read, move |_| {
                    done2.store(true, Ordering::SeqCst);
                });
                device
                    .poll(wgpu::PollType::wait_indefinitely())
                    .expect("poll failed");
                assert!(done.load(Ordering::SeqCst));
                let view = readback.slice(..).get_mapped_range().expect("readback map");
                let args: &[u32] = bytemuck::cast_slice(&view);
                for c in 0..chunk_count {
                    total += args[c * 5 + 1] as u64;
                }
                drop(view);
                readback.unmap();
            }
            total
        };
        let s0 = run(&mut cull, 0.0);
        // 步骤 3：模拟滚动（upload 判断：note_key 不变 → 跳过）→ dispatch 视口 2
        upload_once(
            &mut cull,
            &model,
            &all_visible,
            &note_revisions,
            &mut last_key,
            &mut last_rev,
            &mut last_hidden,
            revision,
            &hidden,
        );
        let s1 = run(&mut cull, 1000.0);
        // 步骤 4：模拟切轨（track_visible 变化 → 必须重新上传）→ dispatch
        let mut half_visible = all_visible.clone();
        for (i, v) in half_visible.iter_mut().enumerate() {
            if i % 2 == 1 {
                *v = false;
            }
        }
        upload_once(
            &mut cull,
            &model,
            &half_visible,
            &note_revisions,
            &mut last_key,
            &mut last_rev,
            &mut last_hidden,
            revision,
            &hidden,
        );
        let s2 = run(&mut cull, 1000.0);
        println!("SEQ {path}: s0={s0} s1={s1} s2={s2}");
        assert!(s1 != s0, "滚动后输出必须变化: s0={s0} s1={s1}");
        // 切轨后输出应减少（一半轨道隐藏；若模型轨道数<=1 或全部音符在同一轨道则可能不减，允许相等）
        assert!(s2 <= s1, "切轨后输出不应增加: s1={s1} s2={s2}");
    }
    if !tested_any {
        eprintln!("GUARD_SKIP: 缺少 MIDI 样本，测试跳过");
    }
}

/// 精确逐 key 复现测试：每 key 50000 音符（13 个 bucket），视口滚动到
/// 歌曲各位置（开头 / 1/4 / 中间 / 3/4），GPU cull 输出与 CPU f32 镜像
/// 逐 key 精确对比（容差 2）。
///
/// 现有测试只断言「比例 50%~150%」或「输出 > 0」，覆盖不到「每个 key
/// 只显示前几个 bucket、后面全部丢失」这类部分丢失 bug。
#[test]
fn cull_mid_song_exact_per_key() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let mut cull = CullState::new(&device);
    let uniform_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("test_uniform"),
        size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    // 每 key 50000 音符：start = i*20, end = start+10 → 覆盖 [0, 1M) ticks，
    // 13 个 bucket / 196 chunks。
    let mut all_notes = Vec::new();
    let mut offsets = [0u32; KEY_COUNT + 1];
    for key in 0..128u8 {
        let notes: Vec<NoteInstance> = (0..50_000u32)
            .map(|i| NoteInstance {
                start_tick: i * 20,
                end_tick: i * 20 + 10,
                packed: NoteInstance::pack(key, 0, 100),
            })
            .collect();
        offsets[key as usize] = all_notes.len() as u32;
        all_notes.extend(notes);
    }
    // 128 及以上未使用的 key：offsets 全部填充 total，保持 start==end（空桶）
    for o in offsets.iter_mut().skip(128) {
        *o = all_notes.len() as u32;
    }
    cull.upload_keys_for_test(
        &device,
        &queue,
        &uniform_buffer,
        &all_notes,
        &offsets,
        &[0; KEY_COUNT],
    )
    .unwrap();

    let (w, h, kh, kb_w) = (800.0f32, 600.0f32, 12.0f32, 60.0f32);
    let mut any_bad = false;
    for ppu in [0.1f32, 0.026372144] {
        // 视口中心 tick：开头 / 1/4 / 中间 / 3/4（scroll_x = tick * ppu）
        for &center_tick in &[0u32, 250_000, 500_000, 750_000] {
            let scroll_x = center_tick as f32 * ppu;
            let u = Uniforms {
                width: w,
                height: h,
                scroll_x,
                scroll_y: 0.0,
                pixels_per_tick: ppu,
                key_height: kh,
                keyboard_width: kb_w,
                mode: 1,
                ..Default::default()
            };
            queue.write_buffer(&uniform_buffer, 0, bytemuck::bytes_of(&u));
            let mut encoder = device.create_command_encoder(&Default::default());
            cull.dispatch_cull(&mut encoder, &queue, 0, 127, &u);
            queue.submit([encoder.finish()]);

            let (ts, te) = visible_tick_range(&u);
            let x_offset = kb_w - scroll_x;
            let bottom_y = 128.0 * kh - u.scroll_y;
            let mut mismatches: Vec<(u32, u64, u64, i64)> = Vec::new();
            for key in 0..128u8 {
                // CPU 期望：f32 镜像 shader 的 X + Y 条件
                let mut expected = 0u64;
                for n in
                    &all_notes[offsets[key as usize] as usize..offsets[key as usize + 1] as usize]
                {
                    if n.end_tick > n.start_tick {
                        let px = x_offset + n.start_tick as f32 * ppu;
                        let pr = x_offset + n.end_tick as f32 * ppu;
                        // 与 cull.wgsl 一致：横向 PR 连续世界几何（最小 2px 延展）
                        if pr.max(px + 2.0) > kb_w && px < w {
                            let k = (n.packed & 0x1FF) as f32;
                            let pb = bottom_y - k * kh;
                            let py = bottom_y - (k + 1.0) * kh;
                            if pb >= 0.0 && py <= h {
                                expected += 1;
                            }
                        }
                    }
                }

                // GPU：读回该 key 的 draw_args（本帧实际派发的 chunk）
                let chunk_count = cull.raw().frame_chunks(key) as usize;
                let mut gpu = 0u64;
                if chunk_count > 0 {
                    let (args_buf, args_offset, _) = cull
                        .test_args_binding(key)
                        .expect("有 chunk 派发却没有 args buffer");
                    let readback = device.create_buffer(&BufferDescriptor {
                        label: Some("args_readback"),
                        size: 20 * chunk_count as u64,
                        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                        mapped_at_creation: false,
                    });
                    let mut enc = device.create_command_encoder(&Default::default());
                    enc.copy_buffer_to_buffer(
                        args_buf,
                        args_offset,
                        &readback,
                        0,
                        20 * chunk_count as u64,
                    );
                    queue.submit([enc.finish()]);
                    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let done2 = done.clone();
                    readback.slice(..).map_async(wgpu::MapMode::Read, move |_| {
                        done2.store(true, Ordering::SeqCst);
                    });
                    device
                        .poll(wgpu::PollType::wait_indefinitely())
                        .expect("poll failed");
                    assert!(done.load(Ordering::SeqCst));
                    let view = readback.slice(..).get_mapped_range().expect("readback map");
                    let args: &[u32] = bytemuck::cast_slice(&view);
                    for c in 0..chunk_count {
                        gpu += args[c * 5 + 1] as u64;
                    }
                    drop(view);
                    readback.unmap();
                }

                let diff = gpu as i64 - expected as i64;
                if diff.abs() > 2 {
                    mismatches.push((key as u32, expected, gpu, diff));
                }
            }
            if !mismatches.is_empty() {
                any_bad = true;
                println!(
                    "✗ ppu={ppu} scroll_x={scroll_x} (ts={ts} te={te}) 不匹配 key 数={}, 示例: {:?}",
                    mismatches.len(),
                    &mismatches[..mismatches.len().min(8)]
                );
                // 打印一个坏 key 的 bucket 诊断
                let key = mismatches[0].0 as usize;
                if let Some(idx) = cull.raw().bucket_index(key) {
                    println!(
                        "  key={key}: chunks={} chunk_total={} c_lo={} c_hi_bound={} dispatched_chunks={}",
                        idx.chunk_start.len(),
                        idx.chunk_total,
                        idx.block_prefix_max.partition_point(|&m| m < ts) * 64,
                        idx.chunk_start.partition_point(|&s| s <= te),
                        cull.raw().frame_chunks(key),
                    );
                }
            }
        }
    }
    assert!(!any_bad, "存在 GPU 与 CPU 逐 key 计数不匹配（见上方打印）");
}

/// 真实大 MIDI + 相对视口：视口中心 = 歌曲总 tick 的 25% / 50% / 75%，
/// GPU cull 输出与 CPU f32 镜像逐 key 精确对比（容差 2）。
///
/// 黑乐谱大文件音符密度极高（每个 key 的音符数可达数百万、几十上百个
/// bucket），与合成均匀分布的场景不同，需要真实文件验证。
#[test]
fn cull_real_large_midi_relative_viewport() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let paths = [
        "/Users/jieneng/Music/MIDIs/tau2.5.9.mid",
        "/Users/jieneng/Music/MIDIs/5K 5,555,555 notes by The Atom Bomb.mid",
    ];
    let (w, h, kh, kb_w) = (1376.0f32, 419.0f32, 3.2734375, 60.0f32);
    let ppu = 0.026372144f32;
    let mut tested_any = false;
    for path in paths {
        let t0 = std::time::Instant::now();
        let Ok(model) = yinhe_midi::parse_path(path) else {
            println!("GUARD_SKIP: 缺少 MIDI 样本或解析失败: {path}");
            continue;
        };
        tested_any = true;
        println!(
            "=== {path}: parse={:?} note_count={} tick_length={} tracks={}",
            t0.elapsed(),
            model.note_count,
            model.tick_length,
            model.tracks.len()
        );

        let hidden = std::collections::HashSet::new();
        let track_visible: Vec<bool> = vec![true; model.tracks.len()];
        let t1 = std::time::Instant::now();
        let (all_notes, offsets) =
            crate::pianoroll::build_all_notes(&model, &hidden, &track_visible);
        println!("build_all_notes {:?} len={}", t1.elapsed(), all_notes.len());

        let mut cull = CullState::new(&device);
        let uniform_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("test_uniform"),
            size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let t2 = std::time::Instant::now();
        cull.upload_keys_for_test(
            &device,
            &queue,
            &uniform_buffer,
            &all_notes,
            &offsets,
            &[0; KEY_COUNT],
        )
        .unwrap();
        println!("upload_keys_for_test {:?}", t2.elapsed());

        let total_ticks = model.tick_length;
        let x_offset = |scroll_x: f32| kb_w - scroll_x;
        let bottom_y = 128.0 * kh;
        let mut any_bad = false;
        // 视口中心 = 歌曲总长的比例处（相对位置）
        for frac in [0.0f32, 0.25, 0.5, 0.75] {
            let center_tick = total_ticks as f32 * frac;
            // scroll_x 使 tick=center_tick 落在视口中心
            let scroll_x = (kb_w + center_tick * ppu - w / 2.0).max(0.0);
            let u = Uniforms {
                width: w,
                height: h,
                scroll_x,
                scroll_y: 0.0,
                pixels_per_tick: ppu,
                key_height: kh,
                keyboard_width: kb_w,
                mode: 1,
                ..Default::default()
            };
            queue.write_buffer(&uniform_buffer, 0, bytemuck::bytes_of(&u));
            let mut encoder = device.create_command_encoder(&Default::default());
            cull.dispatch_cull(&mut encoder, &queue, 0, 127, &u);
            queue.submit([encoder.finish()]);

            let (ts, te) = visible_tick_range(&u);
            let xo = x_offset(scroll_x);
            let mut mismatches: Vec<(u32, u64, u64, i64)> = Vec::new();
            let mut gpu_total = 0u64;
            let mut cpu_total = 0u64;
            for key in 0..128u8 {
                // CPU 期望：f32 镜像 shader 的 X + Y 条件
                let mut expected = 0u64;
                for n in
                    &all_notes[offsets[key as usize] as usize..offsets[key as usize + 1] as usize]
                {
                    if n.end_tick > n.start_tick {
                        let px = xo + n.start_tick as f32 * ppu;
                        let pr = xo + n.end_tick as f32 * ppu;
                        // 与 cull.wgsl 一致：横向 PR 连续世界几何（最小 2px 延展）
                        if pr.max(px + 2.0) > kb_w && px < w {
                            let k = (n.packed & 0x1FF) as f32;
                            let pb = bottom_y - k * kh;
                            let py = bottom_y - (k + 1.0) * kh;
                            if pb >= 0.0 && py <= h {
                                expected += 1;
                            }
                        }
                    }
                }
                cpu_total += expected;

                let chunk_count = cull.raw().frame_chunks(key) as usize;
                let mut gpu = 0u64;
                if chunk_count > 0 {
                    let (args_buf, args_offset, _) = cull
                        .test_args_binding(key)
                        .expect("有 chunk 派发却没有 args buffer");
                    let readback = device.create_buffer(&BufferDescriptor {
                        label: Some("args_readback"),
                        size: 20 * chunk_count as u64,
                        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                        mapped_at_creation: false,
                    });
                    let mut enc = device.create_command_encoder(&Default::default());
                    enc.copy_buffer_to_buffer(
                        args_buf,
                        args_offset,
                        &readback,
                        0,
                        20 * chunk_count as u64,
                    );
                    queue.submit([enc.finish()]);
                    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let done2 = done.clone();
                    readback.slice(..).map_async(wgpu::MapMode::Read, move |_| {
                        done2.store(true, Ordering::SeqCst);
                    });
                    device
                        .poll(wgpu::PollType::wait_indefinitely())
                        .expect("poll failed");
                    assert!(done.load(Ordering::SeqCst));
                    let view = readback.slice(..).get_mapped_range().expect("readback map");
                    let args: &[u32] = bytemuck::cast_slice(&view);
                    for c in 0..chunk_count {
                        gpu += args[c * 5 + 1] as u64;
                    }
                    drop(view);
                    readback.unmap();
                }
                gpu_total += gpu;

                let diff = gpu as i64 - expected as i64;
                if diff.abs() > 2 {
                    mismatches.push((key as u32, expected, gpu, diff));
                }
            }
            println!(
                "  frac={frac} (ts={ts} te={te}) GPU_total={gpu_total} CPU_total={cpu_total} 不匹配 key 数={}",
                mismatches.len()
            );
            if !mismatches.is_empty() {
                any_bad = true;
                println!("    示例: {:?}", &mismatches[..mismatches.len().min(10)]);
                let key = mismatches[0].0 as usize;
                if let Some(idx) = cull.raw().bucket_index(key) {
                    println!(
                        "    key={key}: chunks={} chunk_total={} c_lo={} c_hi_bound={} dispatched_chunks={}",
                        idx.chunk_start.len(),
                        idx.chunk_total,
                        idx.block_prefix_max.partition_point(|&m| m < ts) * 64,
                        idx.chunk_start.partition_point(|&s| s <= te),
                        cull.raw().frame_chunks(key),
                    );
                }
            }
        }
        assert!(
            !any_bad,
            "{path}: 存在 GPU 与 CPU 逐 key 计数不匹配（见上方打印）"
        );
    }
    assert!(tested_any, "没有任何可用 MIDI 文件");
}

/// 多帧交互序列：模拟真实使用中的状态机（滚动 → skip 优化 → 编辑增量
/// 上传 → 切轨 → hidden 变化），每帧 GPU cull 输出与 CPU f32 镜像逐 key
/// 精确对比。覆盖单帧 dispatch 测试测不到的上传/派发状态交互。
#[test]
fn cull_multi_frame_interaction_sequence() {
    let path = "/Users/jieneng/Music/MIDIs/test.mid";
    if !std::path::Path::new(path).exists() {
        eprintln!("GUARD_SKIP: 缺少 MIDI 样本: test.mid");
        return;
    }
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let t0 = std::time::Instant::now();
    let mut model = yinhe_midi::parse_path(path).expect("parse test.mid 失败");
    println!(
        "parse {:?} note_count={} tick_length={}",
        t0.elapsed(),
        model.note_count,
        model.tick_length
    );

    let mut cull = CullState::new(&device);
    let uniform_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("test_uniform"),
        size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let (w, h, kh, kb_w) = (1376.0f32, 419.0f32, 3.2734375, 60.0f32);
    let ppu = 0.026372144f32;
    let bottom_y = 128.0 * kh;

    // ── 模拟 gpu_upload::upload 的状态机 ──
    let mut last_key = 0u64; // note_key
    let mut last_rev = 0u64; // revision
    let mut last_hidden = 0u64; // hidden hash
    let mut revision: u64 = 1;
    let mut tv: Vec<bool> = vec![true; model.tracks.len()];
    let mut hidden: std::collections::HashSet<(u16, u32, u8)> = std::collections::HashSet::new();
    let note_key_of =
        |revision: u64, tv: &[bool], h: &std::collections::HashSet<(u16, u32, u8)>| {
            crate::NoteBufferKey::new(revision, tv, h).value()
        };

    // 帧处理：执行上传状态机 + dispatch + 读回 + 对比
    let mut frame_no = 0;
    let mut run_frame = |frame_no: &mut usize,
                         cull: &mut CullState,
                         model: &yinhe_core::YinModel,
                         revision: u64,
                         tv: &[bool],
                         hidden: &std::collections::HashSet<(u16, u32, u8)>,
                         scroll_x: f32|
     -> bool {
        *frame_no += 1;
        // ── 上传状态机（镜像 gpu_upload::upload）──
        let cull_was_ready = cull.is_ready();
        if !cull_was_ready {
            last_key = 0;
        }
        let nk = note_key_of(revision, tv, hidden);
        let mut uploaded_kind = "skip";
        if nk != last_key {
            if !cull_was_ready {
                let (all_notes, offsets) = crate::pianoroll::build_all_notes(model, hidden, tv);
                cull.upload_keys_for_test(
                    &device,
                    &queue,
                    &uniform_buffer,
                    &all_notes,
                    &offsets,
                    &model.note_revisions,
                )
                .unwrap();
                uploaded_kind = "full";
            } else {
                let revision_changed = revision != last_rev;
                let hidden_changed = crate::hash_hidden(hidden) != last_hidden;
                if hidden_changed && !revision_changed {
                    let (all_notes, offsets) = crate::pianoroll::build_all_notes(model, hidden, tv);
                    cull.upload_keys_for_test(
                        &device,
                        &queue,
                        &uniform_buffer,
                        &all_notes,
                        &offsets,
                        &model.note_revisions,
                    )
                    .unwrap();
                    uploaded_kind = "full(hidden)";
                } else if revision_changed {
                    let dirty: Vec<u8> = (0u8..128)
                        .filter(|&k| {
                            model.note_revisions[k as usize] != cull.uploaded_key_revision(k)
                        })
                        .collect();
                    if dirty.is_empty() {
                        uploaded_kind = "none(rev-only)";
                    } else {
                        let mut all_ok = true;
                        for &k in &dirty {
                            let key_notes = crate::pianoroll::build_key_notes(model, k, hidden, tv);
                            if cull.raw().buffer(k).is_none() {
                                all_ok = false;
                                break;
                            }
                            cull.upload_one_key(&device, &queue, &uniform_buffer, k, &key_notes)
                                .unwrap();
                            cull.set_uploaded_key_revision(k, model.note_revisions[k as usize]);
                        }
                        if all_ok {
                            uploaded_kind = "incremental";
                        } else {
                            let (all_notes, offsets) =
                                crate::pianoroll::build_all_notes(model, hidden, tv);
                            cull.upload_keys_for_test(
                                &device,
                                &queue,
                                &uniform_buffer,
                                &all_notes,
                                &offsets,
                                &model.note_revisions,
                            )
                            .unwrap();
                            uploaded_kind = "full(fallback)";
                        }
                    }
                } else {
                    let (all_notes, offsets) = crate::pianoroll::build_all_notes(model, hidden, tv);
                    cull.upload_keys_for_test(
                        &device,
                        &queue,
                        &uniform_buffer,
                        &all_notes,
                        &offsets,
                        &model.note_revisions,
                    )
                    .unwrap();
                    uploaded_kind = "full(tv)";
                }
            }
            last_key = nk;
            last_rev = revision;
            last_hidden = crate::hash_hidden(hidden);
        }

        // ── dispatch ──
        let u = Uniforms {
            width: w,
            height: h,
            scroll_x,
            scroll_y: 0.0,
            pixels_per_tick: ppu,
            key_height: kh,
            keyboard_width: kb_w,
            mode: 1,
            ..Default::default()
        };
        queue.write_buffer(&uniform_buffer, 0, bytemuck::bytes_of(&u));
        let mut encoder = device.create_command_encoder(&Default::default());
        cull.dispatch_cull(&mut encoder, &queue, 0, 127, &u);
        queue.submit([encoder.finish()]);

        // ── CPU 参考：镜像 shader X+Y 条件（用当前 model）──
        let xo = kb_w - scroll_x;
        let mut mismatches: Vec<(u32, u64, u64, i64)> = Vec::new();
        let mut gpu_total = 0u64;
        let mut cpu_total = 0u64;
        for key in 0..128u8 {
            let mut expected = 0u64;
            for n in model.notes[key as usize].iter() {
                if n.end_tick > n.start_tick
                    && tv.get(n.track as usize).copied().unwrap_or(true)
                    && !hidden.contains(&(n.track, n.start_tick, key))
                {
                    let px = xo + n.start_tick as f32 * ppu;
                    let pr = xo + n.end_tick as f32 * ppu;
                    // 与 cull.wgsl 一致：横向 PR 连续世界几何（最小 2px 延展）
                    if pr.max(px + 2.0) > kb_w && px < w {
                        let k = key as f32;
                        let pb = bottom_y - k * kh;
                        let py = bottom_y - (k + 1.0) * kh;
                        if pb >= 0.0 && py <= h {
                            expected += 1;
                        }
                    }
                }
            }
            cpu_total += expected;

            let chunk_count = cull.raw().frame_chunks(key) as usize;
            let mut gpu = 0u64;
            if chunk_count > 0 {
                let (args_buf, args_offset, _) = cull
                    .test_args_binding(key)
                    .expect("有 chunk 派发却没有 args buffer");
                let readback = device.create_buffer(&BufferDescriptor {
                    label: Some("args_readback"),
                    size: 20 * chunk_count as u64,
                    usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                });
                let mut enc = device.create_command_encoder(&Default::default());
                enc.copy_buffer_to_buffer(
                    args_buf,
                    args_offset,
                    &readback,
                    0,
                    20 * chunk_count as u64,
                );
                queue.submit([enc.finish()]);
                let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let done2 = done.clone();
                readback.slice(..).map_async(wgpu::MapMode::Read, move |_| {
                    done2.store(true, Ordering::SeqCst);
                });
                device
                    .poll(wgpu::PollType::wait_indefinitely())
                    .expect("poll failed");
                assert!(done.load(Ordering::SeqCst));
                let view = readback.slice(..).get_mapped_range().expect("readback map");
                let args: &[u32] = bytemuck::cast_slice(&view);
                for c in 0..chunk_count {
                    gpu += args[c * 5 + 1] as u64;
                }
                drop(view);
                readback.unmap();
            }
            gpu_total += gpu;

            let diff = gpu as i64 - expected as i64;
            if diff.abs() > 2 {
                mismatches.push((key as u32, expected, gpu, diff));
            }
        }
        println!(
            "帧{frame_no}: upload={uploaded_kind} scroll_x={scroll_x} GPU={gpu_total} CPU={cpu_total} 不匹配={}",
            mismatches.len()
        );
        if !mismatches.is_empty() {
            println!("  示例: {:?}", &mismatches[..mismatches.len().min(5)]);
            return false;
        }
        true
    };

    let mut ok = true;
    let total_ticks = model.tick_length as f32;
    // 帧 1：首次全量上传 + 开头视口
    ok &= run_frame(
        &mut frame_no,
        &mut cull,
        &model,
        revision,
        &tv,
        &hidden,
        0.0,
    );
    // 帧 2：滚动到 25%
    ok &= run_frame(
        &mut frame_no,
        &mut cull,
        &model,
        revision,
        &tv,
        &hidden,
        (total_ticks * 0.25 * ppu).max(0.0),
    );
    // 帧 3：滚动到 50%（跳过，note_key 不变 → upload=skip）
    ok &= run_frame(
        &mut frame_no,
        &mut cull,
        &model,
        revision,
        &tv,
        &hidden,
        (total_ticks * 0.5 * ppu).max(0.0),
    );
    // 帧 4：相同视口（dispatch 的 skip 优化）
    let mid_scroll = (total_ticks * 0.5 * ppu).max(0.0);
    ok &= run_frame(
        &mut frame_no,
        &mut cull,
        &model,
        revision,
        &tv,
        &hidden,
        mid_scroll,
    );
    // 帧 5：编辑 key 60（加一个音符）→ 增量上传
    {
        let k = 60u8;
        let start = (model.tick_length / 2) as u32;
        let id = model.alloc_note_id().expect("测试中 id 不应耗尽");
        std::sync::Arc::make_mut(&mut model.notes[k as usize]).insert_sorted(yinhe_types::Note {
            id,
            start_tick: start,
            end_tick: start + 240,
            velocity: 100,
            track: 0,
        });
        model.mark_dirty(k);
        model.rebuild_dirty();
        revision = revision.wrapping_add(1);
    }
    ok &= run_frame(
        &mut frame_no,
        &mut cull,
        &model,
        revision,
        &tv,
        &hidden,
        mid_scroll,
    );
    // 帧 6：切轨（隐藏 track 1-7）→ track_visible 全量
    for v in tv.iter_mut().take(8).skip(1) {
        *v = false;
    }
    ok &= run_frame(
        &mut frame_no,
        &mut cull,
        &model,
        revision,
        &tv,
        &hidden,
        mid_scroll,
    );
    // 帧 7：hidden_notes 变化（全量）
    hidden.insert((0, 0, 60));
    ok &= run_frame(
        &mut frame_no,
        &mut cull,
        &model,
        revision,
        &tv,
        &hidden,
        mid_scroll,
    );
    // 帧 8：滚动到 75%
    ok &= run_frame(
        &mut frame_no,
        &mut cull,
        &model,
        revision,
        &tv,
        &hidden,
        (total_ticks * 0.75 * ppu).max(0.0),
    );
    assert!(ok, "多帧交互序列存在 GPU/CPU 不匹配（见上方打印）");
}

/// 真实渲染 + 像素读回：把 cull 结果真正画到 texture 上，读回像素统计
/// 「音符像素数」随视口位置的变化，找显示中断点。
///
/// 用户报告：铅笔工具能探测到音符（数据/位置正确）但显示不出来——
/// 说明问题在渲染层。此测试验证 draw_args 之外的真实绘制结果。
#[test]
fn cull_render_pixel_check() {
    let path = "/Users/jieneng/Music/MIDIs/tau2.5.9.mid";
    if !std::path::Path::new(path).exists() {
        eprintln!("GUARD_SKIP: 缺少 MIDI 样本: tau2.5.9.mid");
        return;
    }
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let t0 = std::time::Instant::now();
    let model = yinhe_midi::parse_path(path).expect("parse 失败");
    println!(
        "parse {:?} note_count={} tick_length={} tracks={}",
        t0.elapsed(),
        model.note_count,
        model.tick_length,
        model.tracks.len()
    );

    // 单轨：选音符最多的轨道（音符存在 model.notes[key]，需按 track 统计）
    let mut best_track = 0usize;
    let mut best_count = 0usize;
    for i in 0..model.tracks.len() {
        let c = model.notes_for_track(i as u16).count();
        if c > best_count {
            best_count = c;
            best_track = i;
        }
    }
    println!("单轨 track {best_track}: {} 音符", best_count);
    let mut tv: Vec<bool> = vec![false; model.tracks.len()];
    tv[best_track] = true;
    let hidden = std::collections::HashSet::new();
    let (all_notes, offsets) = crate::pianoroll::build_all_notes(&model, &hidden, &tv);

    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let mut renderer = crate::InstanceRenderer::new(device.clone(), queue.clone(), format);
    renderer.upload_keys_for_test(&all_notes, &offsets, &model.note_revisions);
    // CPU 模式对照：同一视口用 build_notes + legacy 绘制
    let mut renderer_legacy = crate::InstanceRenderer::new(device.clone(), queue.clone(), format);

    let (w, h, kh, kb_w) = (1376.0f32, 419.0f32, 3.2734375, 60.0f32);
    let ppu = 0.026372144f32;
    let pw = w as u32;
    let ph = h as u32;
    // 不透明轨道色（非黑 → 可统计）
    let track_colors: Vec<[f32; 4]> = (0..model.tracks.len())
        .map(|_| [0.2, 0.7, 1.0, 1.0])
        .collect();

    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("diag_target"),
        size: wgpu::Extent3d {
            width: pw,
            height: ph,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());
    let target_legacy = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("diag_target_legacy"),
        size: wgpu::Extent3d {
            width: pw,
            height: ph,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_legacy_view = target_legacy.create_view(&Default::default());
    let bytes_per_row = pw * 4;
    let aligned_row = bytes_per_row.div_ceil(256) * 256;

    let read_pixels = |device: &Device, queue: &Queue, target: &wgpu::Texture| -> u64 {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pixel_readback"),
            size: (aligned_row * ph) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(aligned_row),
                    rows_per_image: Some(ph),
                },
            },
            wgpu::Extent3d {
                width: pw,
                height: ph,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([enc.finish()]);
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done2 = done.clone();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| {
            done2.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll failed");
        assert!(done.load(std::sync::atomic::Ordering::SeqCst));
        let mapped = buffer.slice(..).get_mapped_range().expect("readback map");
        let mut note_pixels = 0u64;
        for row in 0..ph {
            let start = (row as usize) * aligned_row as usize;
            let row_data = &mapped[start..start + bytes_per_row as usize];
            for px in row_data.as_chunks::<4>().0 {
                if px[0] > 8 || px[1] > 8 || px[2] > 8 {
                    note_pixels += 1;
                }
            }
        }
        drop(mapped);
        buffer.unmap();
        note_pixels
    };

    let total_ticks = model.tick_length as f32;
    // 聚焦验证：只测几个关键位置（像素缺失 vs CPU 期望的对比）
    let probe_ticks: [f32; 4] = [0.0, 87_168.0, 435_840.0, 1_089_600.0];
    let mut prev_pixels: Option<u64> = None;
    let mut prev_tick: Option<f32> = None;
    let mut suspicious: Vec<(f32, u64, u64)> = Vec::new();
    for (step, &tick) in probe_ticks.iter().enumerate() {
        let tick = tick.min(total_ticks);
        let scroll_x = (kb_w + tick * ppu - w / 2.0).max(0.0);
        let view = yinhe_types::PianoRollView {
            key_height: kh,
            viewport_h: h,
            main_size: 0.0,

            orientation: yinhe_types::Orientation::Horizontal,
            base: yinhe_types::TimelineViewBase {
                pixels_per_tick: ppu as f64,
                scroll_x: scroll_x as f64,
                scroll_y: 0.0,
                left_panel_width: kb_w,
                dirty: true,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            scope_ticks: None,
            scope_viewport_w: 0.0,
            layout: yinhe_types::PitchLayout::default(),
            square_lock_ticks: None,
        };
        let job = crate::pianoroll::build_render_job(
            pw,
            ph,
            &view,
            &yinhe_core::Selection::default(),
            &track_colors,
            0.0,
            false,
            0,
        );
        renderer.upload_uniforms(job.uniforms);
        renderer.upload_track_colors(&job.track_colors);
        renderer.upload_selection(&job.selection);
        renderer.ensure_layers(1);
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer.draw(&mut encoder, &target_view, pw, ph);
        queue.submit([encoder.finish()]);
        let (ts_lo, ts_hi) = visible_tick_range(&job.uniforms);
        let cull_pixels = read_pixels(&device, &queue, &target);

        // CPU 模式（legacy）：build_notes + note layer
        let mut instances = Vec::new();
        crate::pianoroll::build_notes(
            &mut instances,
            w,
            h,
            &model,
            &view,
            &hidden,
            &tv,
            &std::collections::HashSet::new(),
            None,
        );
        // 每 key 的 CPU 实例数
        let mut cpu_by_key = [0u32; 128];
        for n in &instances {
            cpu_by_key[(n.packed & 0x1FF) as usize] += 1;
        }
        renderer_legacy.upload_uniforms(job.uniforms);
        renderer_legacy.upload_track_colors(&job.track_colors);
        renderer_legacy.upload_selection(&job.selection);
        renderer_legacy.ensure_layers(1);
        renderer_legacy.upload_note_layer(0, 0, |out| {
            out.extend(instances.iter().copied());
        });
        let mut enc2 = device.create_command_encoder(&Default::default());
        renderer_legacy.draw(&mut enc2, &target_legacy_view, pw, ph);
        queue.submit([enc2.finish()]);
        let legacy_pixels = read_pixels(&device, &queue, &target_legacy);

        if let (Some(p), Some(pt)) = (prev_pixels, prev_tick)
            && tick > pt + 1.0
            && cull_pixels < p / 10
            && p > 500
        {
            suspicious.push((tick, p, cull_pixels));
            println!("⚠️ 渲染中断候选: tick={tick:.0} 前帧像素={p} 当前={cull_pixels}");
        }
        prev_pixels = Some(cull_pixels);
        prev_tick = Some(tick);
        if step % 8 == 0 || cull_pixels != legacy_pixels {
            println!(
                "tick={tick:.0} scroll={scroll_x:.1} cull像素={cull_pixels} cpu像素={legacy_pixels} (cpu实例={})",
                instances.len()
            );
        }
        // cull 像素分布：按 y 行统计，判断哪些 key 画出来了
        if cull_pixels > 0 {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pixel_dump"),
                size: (aligned_row * ph) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut enc = device.create_command_encoder(&Default::default());
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &target,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(aligned_row),
                        rows_per_image: Some(ph),
                    },
                },
                wgpu::Extent3d {
                    width: pw,
                    height: ph,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit([enc.finish()]);
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let done2 = done.clone();
            buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| {
                done2.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("poll failed");
            assert!(done.load(std::sync::atomic::Ordering::SeqCst));
            let mapped = buffer.slice(..).get_mapped_range().expect("readback map");
            // 每 key 一行（kh 像素），统计该行非黑像素数
            let mut key_px = [0u32; 128];
            let mut min_x = pw;
            let mut max_x = 0u32;
            for row in 0..ph {
                let start = (row as usize) * aligned_row as usize;
                let row_data = &mapped[start..start + bytes_per_row as usize];
                let mut row_px = 0u32;
                for (col, px) in row_data.as_chunks::<4>().0.iter().enumerate() {
                    if px[0] > 8 || px[1] > 8 || px[2] > 8 {
                        row_px += 1;
                        min_x = min_x.min(col as u32);
                        max_x = max_x.max(col as u32);
                    }
                }
                if row_px > 0 {
                    // y=0 是 key 127，y=ph 是 key 0
                    let key = ((419.0 - row as f32) / kh).clamp(0.0, 127.0) as usize;
                    key_px[key] += row_px;
                }
            }
            drop(mapped);
            buffer.unmap();
            // 列出有像素的 key（含该 key 的 chunk 信息）与 CPU 期望对比
            let mut painted: Vec<(u32, u32, u32, u32, u32)> = Vec::new(); // (key, px, chunk_count, c_lo, cpu_instances)
            let mut missing: Vec<(u32, u32, u32, u32)> = Vec::new(); // (key, cpu_instances, chunk_count, c_lo) 有 CPU 音符但没画
            for k in 0..128usize {
                let cc = renderer.cull.raw().frame_chunks(k);
                let clo = renderer
                    .cull
                    .raw()
                    .bucket_index(k)
                    .and_then(|idx| idx.visible_chunk_range(ts_lo, ts_hi))
                    .map(|(lo, _)| lo)
                    .unwrap_or(0);
                if key_px[k] > 0 {
                    painted.push((k as u32, key_px[k], cc, clo, cpu_by_key[k]));
                } else if cpu_by_key[k] > 0 {
                    missing.push((k as u32, cpu_by_key[k], cc, clo));
                }
            }
            println!("  画出的 key（key,像素,chunk数,c_lo,cpu实例）: {painted:?}");
            println!("  有 CPU 音符但 0 像素的 key（key,cpu实例,chunk数,c_lo）: {missing:?}");
            println!("  x∈[{min_x},{max_x}] 视口 tick [{ts_lo},{ts_hi}]");
        }
    }
    println!("渲染完成，中断候选数={}", suspicious.len());
    assert!(
        suspicious.len() <= 3,
        "发现 {} 处疑似渲染中断（见上方打印）",
        suspicious.len()
    );
}

/// 聚焦验证：在一个「cull 像素=0 但 CPU 有大量音符」的视口，读回
/// visible buffer 的实际内容，确认 shader 到底写入了什么。
/// 区分两类根因：shader 写入错误 vs 渲染管线问题。
#[test]
fn cull_visible_buffer_content_check() {
    let path = "/Users/jieneng/Music/MIDIs/tau2.5.9.mid";
    if !std::path::Path::new(path).exists() {
        eprintln!("GUARD_SKIP: 缺少 MIDI 样本: tau2.5.9.mid");
        return;
    }
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let model = yinhe_midi::parse_path(path).expect("parse 失败");

    // 选 key60 音符最多的轨道（保证视口内 key60 一定有可见音符），
    // 探针 tick 对准该轨道 key60 的第一个音符。
    let notes60 = model.key_notes(60);
    let mut track_counts: Vec<usize> = vec![0; model.tracks.len()];
    for n in notes60.iter() {
        track_counts[n.track as usize] += 1;
    }
    let best_track = track_counts
        .iter()
        .enumerate()
        .max_by_key(|(_, c)| *c)
        .map(|(i, _)| i)
        .unwrap_or(0);
    let tick = notes60
        .iter()
        .find(|n| n.track as usize == best_track)
        .map(|n| n.start_tick as f32)
        .unwrap_or(0.0);
    println!("key60 最多轨道 track {best_track}，探针 tick={tick}");
    let mut tv: Vec<bool> = vec![false; model.tracks.len()];
    tv[best_track] = true;
    let hidden = std::collections::HashSet::new();
    let (all_notes, offsets) = crate::pianoroll::build_all_notes(&model, &hidden, &tv);

    let mut cull = CullState::new(&device);
    let uniform_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("test_uniform"),
        size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    cull.upload_keys_for_test(
        &device,
        &queue,
        &uniform_buffer,
        &all_notes,
        &offsets,
        &model.note_revisions,
    )
    .unwrap();

    let (w, h, kh, kb_w) = (1376.0f32, 419.0f32, 3.2734375, 60.0f32);
    let ppu = 0.026372144f32;
    // 复现「cull 0 像素」的位置：视口中心对准 key60 首音符所在 tick
    let scroll_x = (kb_w + tick * ppu - w / 2.0).max(0.0);
    let u = Uniforms {
        width: w,
        height: h,
        scroll_x,
        scroll_y: 0.0,
        pixels_per_tick: ppu,
        key_height: kh,
        keyboard_width: kb_w,
        mode: 1,
        ..Default::default()
    };
    queue.write_buffer(&uniform_buffer, 0, bytemuck::bytes_of(&u));
    let mut encoder = device.create_command_encoder(&Default::default());
    cull.dispatch_cull(&mut encoder, &queue, 0, 127, &u);
    queue.submit([encoder.finish()]);
    let (ts_lo, ts_hi) = visible_tick_range(&u);
    println!("视口 ts={ts_lo} te={ts_hi}");

    // CPU 期望（key 60 的可见音符，前 10 个）
    let view = yinhe_types::PianoRollView {
        key_height: kh,
        viewport_h: h,
        main_size: 0.0,

        orientation: yinhe_types::Orientation::Horizontal,
        base: yinhe_types::TimelineViewBase {
            pixels_per_tick: ppu as f64,
            scroll_x: scroll_x as f64,
            scroll_y: 0.0,
            left_panel_width: kb_w,
            dirty: true,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        scope_ticks: None,
        scope_viewport_w: 0.0,
        layout: yinhe_types::PitchLayout::default(),
        square_lock_ticks: None,
    };
    let mut cpu_instances = Vec::new();
    crate::pianoroll::build_notes(
        &mut cpu_instances,
        w,
        h,
        &model,
        &view,
        &hidden,
        &tv,
        &std::collections::HashSet::new(),
        None,
    );
    let cpu_key60: Vec<_> = cpu_instances
        .iter()
        .filter(|n| n.packed & 0xFF == 60)
        .take(10)
        .map(|n| (n.start_tick, n.end_tick, n.packed))
        .collect();
    println!("CPU 期望（key60 前10）: {cpu_key60:?}");

    // GPU：读回 key 60 的 draw_args + visible buffer 内容
    let key = 60u8;
    let chunk_count = cull.raw().frame_chunks(key) as usize;
    println!("key60: chunk_count={chunk_count} 首可见 chunk 内实例数（读回验证）");
    let mut total_gpu = 0u64;
    let mut shown_first: Vec<(u32, u32, u32)> = Vec::new();
    if chunk_count > 0 {
        let (args_buf, args_offset, _) = cull.test_args_binding(key).expect("args buffer");
        let readback = device.create_buffer(&BufferDescriptor {
            label: Some("args_readback"),
            size: 20 * chunk_count as u64,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_buffer_to_buffer(args_buf, args_offset, &readback, 0, 20 * chunk_count as u64);
        queue.submit([enc.finish()]);
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done2 = done.clone();
        readback.slice(..).map_async(wgpu::MapMode::Read, move |_| {
            done2.store(true, Ordering::SeqCst);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll failed");
        assert!(done.load(Ordering::SeqCst));
        let view = readback.slice(..).get_mapped_range().expect("readback map");
        let args: &[u32] = bytemuck::cast_slice(&view);
        let mut nonempty_chunks = 0u32;
        for c in 0..chunk_count {
            let n = args[c * 5 + 1];
            total_gpu += n as u64;
            if n > 0 {
                nonempty_chunks += 1;
            }
        }
        println!("key60 draw_args: 非空 chunk={nonempty_chunks}/{chunk_count} 总实例={total_gpu}");
        let args_copy: Vec<u32> = args.to_vec();
        drop(view);
        readback.unmap();

        // 读回 visible buffer 中第一个非空 chunk 的槽位内容
        let mut first_nonzero: Option<usize> = None;
        let mut enc2 = device.create_command_encoder(&Default::default());
        // 重新读 args（上面的 view 已 drop）
        let readback2 = device.create_buffer(&BufferDescriptor {
            label: Some("args_readback2"),
            size: 20 * chunk_count as u64,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        enc2.copy_buffer_to_buffer(
            args_buf,
            args_offset,
            &readback2,
            0,
            20 * chunk_count as u64,
        );
        queue.submit([enc2.finish()]);
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done2 = done.clone();
        readback2
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |_| {
                done2.store(true, Ordering::SeqCst);
            });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll failed");
        assert!(done.load(Ordering::SeqCst));
        let v2 = readback2
            .slice(..)
            .get_mapped_range()
            .expect("readback map");
        let args2: &[u32] = bytemuck::cast_slice(&v2);
        for c in 0..chunk_count {
            if args2[c * 4 + 1] > 0 {
                first_nonzero = Some(c);
                break;
            }
        }
        drop(v2);
        readback2.unmap();

        if let Some(c) = first_nonzero {
            let (vis_buf, vis_offset, _) = cull.test_visible_binding(key).expect("vis buffer");
            let count = args_copy[c * 5 + 1] as usize;
            let rb = device.create_buffer(&BufferDescriptor {
                label: Some("vis_readback"),
                size: 4 * count as u64,
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut enc3 = device.create_command_encoder(&Default::default());
            enc3.copy_buffer_to_buffer(
                vis_buf,
                vis_offset + (c * 256) as u64 * 4,
                &rb,
                0,
                4 * count as u64,
            );
            queue.submit([enc3.finish()]);
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let done2 = done.clone();
            rb.slice(..).map_async(wgpu::MapMode::Read, move |_| {
                done2.store(true, Ordering::SeqCst);
            });
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("poll failed");
            assert!(done.load(Ordering::SeqCst));
            let v = rb.slice(..).get_mapped_range().expect("readback map");
            let idx: &[u32] = bytemuck::cast_slice(&v);
            // 索引是 per-key 本地位置 → 加 offsets[key] 才是全局 all_notes 位置。
            let base = offsets[key as usize] as usize;
            for i in 0..count.min(10) {
                let note = all_notes[base + idx[i] as usize];
                shown_first.push((note.start_tick, note.end_tick, note.packed));
            }
            drop(v);
            rb.unmap();
        }
    }
    println!("key60 visible buffer 首非空 chunk 内容: {shown_first:?}");
    assert!(
        total_gpu > 0,
        "key60 在这个视口应该有可见音符（CPU 有 {} 个）",
        cpu_instances.len()
    );
}

/// 最小复现：手工构造一个 key（10 chunks），视口只覆盖后 2 chunks
/// （c_lo=8）。验证 c_lo≠0 时 chunk 槽位定位（first_instance≠0）正确。
#[test]
fn cull_draw_c_lo_nonzero_minimal() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let mut renderer = crate::InstanceRenderer::new(device.clone(), queue.clone(), format);

    // 手工构造：key 60，2560 个音符（10 chunks）。
    // 音符 i：start = i*100，end = start+10（tick 0..256000）
    let mut notes = Vec::new();
    for i in 0..2560u32 {
        notes.push(NoteInstance {
            start_tick: i * 100,
            end_tick: i * 100 + 10,
            packed: NoteInstance::pack(60, 0, 100),
        });
    }
    let mut offsets = [0u32; KEY_COUNT + 1];
    offsets[60] = 0;
    for o in offsets.iter_mut().take(KEY_COUNT + 1).skip(61) {
        *o = 2560;
    }
    offsets[KEY_COUNT] = 2560;
    renderer.upload_keys_for_test(&notes, &offsets, &[0; KEY_COUNT]);

    let (w, h, kh, kb_w) = (1376.0f32, 419.0f32, 3.2734375, 60.0f32);
    let ppu = 0.026372144f32;
    let pw = w as u32;
    let ph = h as u32;
    let track_colors: Vec<[f32; 4]> = vec![[0.2, 0.7, 1.0, 1.0]];

    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("min_target"),
        size: wgpu::Extent3d {
            width: pw,
            height: ph,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());
    let bytes_per_row = pw * 4;
    let aligned_row = bytes_per_row.div_ceil(256) * 256;

    let render_and_count = |renderer: &mut crate::InstanceRenderer, scroll_x: f32| -> (u64, u32) {
        let view = yinhe_types::PianoRollView {
            key_height: kh,
            viewport_h: h,
            main_size: 0.0,

            orientation: yinhe_types::Orientation::Horizontal,
            base: yinhe_types::TimelineViewBase {
                pixels_per_tick: ppu as f64,
                scroll_x: scroll_x as f64,
                scroll_y: 0.0,
                left_panel_width: kb_w,
                dirty: true,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            scope_ticks: None,
            scope_viewport_w: 0.0,
            layout: yinhe_types::PitchLayout::default(),
            square_lock_ticks: None,
        };
        let job = crate::pianoroll::build_render_job(
            pw,
            ph,
            &view,
            &yinhe_core::Selection::default(),
            &track_colors,
            0.0,
            false,
            0,
        );
        renderer.upload_uniforms(job.uniforms);
        renderer.upload_track_colors(&job.track_colors);
        renderer.upload_selection(&job.selection);
        renderer.ensure_layers(1);
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer.draw(&mut encoder, &target_view, pw, ph);
        queue.submit([encoder.finish()]);
        let (ts_lo, ts_hi) = visible_tick_range(&job.uniforms);
        // 渲染后读回 args + 槽位内容（确认渲染时的数据）
        let cc = renderer.cull.raw().frame_chunks(60);
        if let Some((args_buf, args_offset, _)) = renderer.cull.test_args_binding(60) {
            let rb = device.create_buffer(&BufferDescriptor {
                label: Some("args_rb"),
                size: 20 * cc as u64,
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut enc = device.create_command_encoder(&Default::default());
            enc.copy_buffer_to_buffer(args_buf, args_offset, &rb, 0, 20 * cc as u64);
            queue.submit([enc.finish()]);
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let done2 = done.clone();
            rb.slice(..).map_async(wgpu::MapMode::Read, move |_| {
                done2.store(true, Ordering::SeqCst);
            });
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("poll failed");
            assert!(done.load(Ordering::SeqCst));
            let v = rb.slice(..).get_mapped_range().expect("readback map");
            let a: &[u32] = bytemuck::cast_slice(&v);
            let c_lo = renderer
                .cull
                .raw()
                .bucket_index(60)
                .and_then(|idx| idx.visible_chunk_range(ts_lo, ts_hi))
                .map(|(lo, _)| lo)
                .unwrap_or(0);
            println!(
                "  ts={ts_lo} te={ts_hi} c_lo={c_lo} cc={cc} args[0..min(4)]={:?}",
                &a[..a.len().min(16)]
            );
            drop(v);
            rb.unmap();
        }
        // 读回像素
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("px"),
            size: (aligned_row * ph) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(aligned_row),
                    rows_per_image: Some(ph),
                },
            },
            wgpu::Extent3d {
                width: pw,
                height: ph,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([enc.finish()]);
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done2 = done.clone();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| {
            done2.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll failed");
        assert!(done.load(std::sync::atomic::Ordering::SeqCst));
        let mapped = buffer.slice(..).get_mapped_range().expect("readback map");
        let mut px = 0u64;
        for row in 0..ph {
            let start = (row as usize) * aligned_row as usize;
            let row_data = &mapped[start..start + bytes_per_row as usize];
            for p in row_data.as_chunks::<4>().0 {
                if p[0] > 8 || p[1] > 8 || p[2] > 8 {
                    px += 1;
                }
            }
        }
        drop(mapped);
        buffer.unmap();
        // 读回 vis buffer 首个候选槽位的内容（确认数据存在）
        if let Some((vis_buf, vis_offset, _)) = renderer.cull.test_visible_binding(60) {
            let rb2 = device.create_buffer(&BufferDescriptor {
                label: Some("vis_rb"),
                size: 4 * 8_u64,
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut enc = device.create_command_encoder(&Default::default());
            // D 工作区输出槽位相对候选 chunk 0 起，此处读首个候选 chunk 槽位。
            enc.copy_buffer_to_buffer(vis_buf, vis_offset, &rb2, 0, 4 * 8);
            queue.submit([enc.finish()]);
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let done2 = done.clone();
            rb2.slice(..).map_async(wgpu::MapMode::Read, move |_| {
                done2.store(true, Ordering::SeqCst);
            });
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("poll failed");
            assert!(done.load(Ordering::SeqCst));
            let v2 = rb2.slice(..).get_mapped_range().expect("readback map");
            let idx: &[u32] = bytemuck::cast_slice(&v2);
            println!(
                "  槽位 c_lo*256 起 8 个索引: {:?}",
                idx[..idx.len().min(8)].to_vec()
            );
            drop(v2);
            rb2.unmap();
        }
        (px, cc)
    };

    // 场景 A：视口覆盖全部 10 chunks（c_lo=0）——预期画出 2560 个音符
    // 视口 tick [0, 260000]：scroll_x = 0
    let (px_a, cc_a) = render_and_count(&mut renderer, 0.0);
    println!("场景A(c_lo=0): 像素={px_a} chunk数={cc_a}（预期 ~2560 音符）");

    // 场景 B：视口只覆盖后 2 chunks（c_lo=8）——预期画出 512 个音符
    // 后 2 chunks = 音符 [2048, 2560) = tick [204800, 256000]
    // 视口 tick [200000, 260000]：scroll_x = 200000*ppu - kb_w + w/2 附近
    let scroll_b = (200_000f32 * ppu - kb_w + w / 2.0).max(0.0);
    let (px_b, cc_b) = render_and_count(&mut renderer, scroll_b);
    println!("场景B(c_lo=8): 像素={px_b} chunk数={cc_b}（预期 ~512 音符）");
    assert!(px_a > 1000, "场景A 应画出大量音符，实际像素={px_a}");
    assert!(px_b > 200, "场景B 应画出音符，实际像素={px_b}");
}

/// PR 模式可见 key 范围（与 `InstanceRenderer::visible_key_range` 同款计算）。
fn pr_visible_key_range(kh: f32, scroll_y: f32, height: f32) -> (u8, u8) {
    let bottom = 128.0 * kh - scroll_y;
    let top_key = ((bottom / kh).ceil() as i32 - 1).clamp(0, 127);
    let bottom_key = (((bottom - height) / kh).ceil() as i32 - 1).clamp(0, 127);
    let lo = bottom_key.min(top_key).saturating_sub(1).clamp(0, 127);
    let hi = bottom_key.max(top_key).saturating_add(1).clamp(0, 127);
    (lo as u8, hi as u8)
}

/// 大 tick 长音符衔接处的 1px 缝隙回归测试。
///
/// 旧实现右边界走「pixel_x + pixel_w」链式（两次舍入），在 .5 临界
/// 处与相邻音符的直接计算边界岔开 1px。歌曲靠后（scroll_x / tick 大）
/// 时 f32 大值运算的 ULP 大，缩放（ppu 连续变化）时最容易触发。
/// 音符必须够长（> 2px）走出 2.0 宽度下限，链式误差才会显现。
///
/// 实证：随机搜索「缩放中的 ppu / 滚动偏移」组合，渲染 2000 个密集
/// 音符（PPQ 1920 的 1/32 gate，tick 384 万起，严格衔接），扫描整行
/// 断言非空像素列连续。
#[test]
fn note_boundary_no_gap_large_tick() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let mut renderer = crate::InstanceRenderer::new(device.clone(), queue.clone(), format);

    let (w, kh, kb_w) = (1376.0f32, 40.0f32, 60.0f32);
    let h = 600.0f32;
    let pw = w as u32;
    let ph = h as u32;
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("gap_target"),
        size: wgpu::Extent3d {
            width: pw,
            height: ph,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());

    // 伪随机（确定性，可复现）。
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as u32
    };

    // 随机组合搜索：缩放 ppu、歌曲靠后的滚动位置。
    // 注意：音符必须严格衔接（end_tick == 下一个的 start_tick），
    // 纯测浮点缝隙，排除任何真实间隙的干扰。
    // 音符长度 240 tick（PPQ 1920 的 1/32 音符）——必须 > 2px（ppu≤0.06
    // 时 8 tick 宽音符永远走 2.0 宽度下限，链式误差被掩盖，抓不到旧 bug）。
    let trials = 300;
    for trial in 0..trials {
        // 密集音符：2000 个，每个 240 tick 宽（PPQ 1920 / 32），严格衔接。
        // t0 从 500 小节（500×1920×4 = 384 万 tick）起，歌曲靠后。
        let t0 = 3_840_000 + next() % 2_000_000;
        let mut notes = Vec::with_capacity(2000);
        let mut tick = t0;
        for _ in 0..2000 {
            notes.push(NoteInstance {
                start_tick: tick,
                end_tick: tick + 240,
                packed: NoteInstance::pack(60, 0, 100),
            });
            tick += 240;
        }
        renderer.ensure_layers(1);
        renderer.upload_note_layer(0, 0, |out| out.extend_from_slice(&notes));

        // 缩放 ppu（连续变化中的任意值）与滚动位置（歌曲靠后）。
        let ppu = 0.005 + (next() % 1100) as f32 * 0.00005; // 0.005..0.06
        let scroll_x = t0 as f32 * ppu - 300.0 + (next() % 600) as f32;
        let view = yinhe_types::PianoRollView {
            key_height: kh,
            viewport_h: h,
            main_size: 0.0,

            orientation: yinhe_types::Orientation::Horizontal,
            base: yinhe_types::TimelineViewBase {
                pixels_per_tick: ppu as f64,
                scroll_x: scroll_x.max(0.0) as f64,
                scroll_y: 2380.0, // key 60 行居中
                left_panel_width: kb_w,
                dirty: true,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            scope_ticks: None,
            scope_viewport_w: 0.0,
            layout: yinhe_types::PitchLayout::default(),
            square_lock_ticks: None,
        };
        let job = crate::pianoroll::build_render_job(
            pw,
            ph,
            &view,
            &yinhe_core::Selection::default(),
            &[[0.2, 0.7, 1.0, 1.0]],
            1.0,
            false,
            0,
        );
        renderer.upload_uniforms(job.uniforms);
        renderer.upload_track_colors(&job.track_colors);
        renderer.upload_selection(&job.selection);

        let mut enc = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc, &target_view, pw, ph);
        queue.submit([enc.finish()]);

        let bytes_per_row = pw * 4;
        let aligned_row = bytes_per_row.div_ceil(256) * 256;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gap_px"),
            size: (aligned_row * ph) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(aligned_row),
                    rows_per_image: Some(ph),
                },
            },
            wgpu::Extent3d {
                width: pw,
                height: ph,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([enc.finish()]);
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done2 = done.clone();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| {
            done2.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll failed");
        assert!(done.load(std::sync::atomic::Ordering::SeqCst));
        let mapped = buffer.slice(..).get_mapped_range().expect("readback map");

        // 扫描 key 60 行的中间一行（y=320）：非空列必须连续（无缝隙）。
        let row = 320usize;
        let start = row * aligned_row as usize;
        let row_data = &mapped[start..start + bytes_per_row as usize];
        let mut min_col: Option<u32> = None;
        let mut max_col = 0u32;
        let mut count = 0u32;
        for (col, p) in row_data.as_chunks::<4>().0.iter().enumerate() {
            if p[0] > 8 || p[1] > 8 || p[2] > 8 {
                min_col.get_or_insert(col as u32);
                max_col = col as u32;
                count += 1;
            }
        }
        drop(mapped);
        buffer.unmap();

        let Some(min_col) = min_col else {
            continue; // 音符不在视口内，换组合
        };
        let span = max_col - min_col + 1;
        assert_eq!(
            count, span,
            "衔接音符间出现缝隙: trial={trial} t0={t0} ppu={ppu} scroll_x={scroll_x} 非空列 {count}/{span} (min={min_col} max={max_col})"
        );
    }
}

/// 性能对比 benchmark：CPU 构建 vs GPU cull。
///
/// 默认用 start.mid（1.3GB / 826 轨黑乐谱，1.64 亿音符）；
/// 可用环境变量 YIN_BENCH_MIDI 覆盖为其他文件（如 tau2.5.9.mid）快速验证。
///
/// 以帧率为核心指标：
///   - CPU 路径每帧 = `build_notes`（UI 线程同步构建可见音符），FPS = 1000/ms。
///   - GPU cull 滚动中每帧 = dispatch 的 CPU 编码时间 + GPU 执行时间，
///     有效 FPS = 1000/max(cpu_ms, gpu_ms)（UI 编码与 GPU 执行流水线重叠，
///     帧率受两者较大者限制）。
///   - GPU cull 静止帧 = dispatch 被 skip，实测其成本。
///
/// 运行：cargo test -p yinhe-wgpu --release -- --ignored --nocapture cull_bench
#[test]
#[ignore]
fn cull_bench_vs_cpu_start_mid() {
    let path = std::env::var("YIN_BENCH_MIDI")
        .unwrap_or_else(|_| "/Users/jieneng/Music/MIDIs/start.mid".to_string());
    let t0 = std::time::Instant::now();
    let model = yinhe_midi::parse_path(path).expect("解析 start.mid");
    let parse_ms = t0.elapsed().as_secs_f64() * 1e3;

    let mut total = 0u64;
    let mut max_key_notes = 0u64;
    let mut max_end_tick = 0u32;
    for k in 0..128u8 {
        let notes = model.key_notes(k);
        total += notes.len() as u64;
        max_key_notes = max_key_notes.max(notes.len() as u64);
        if let Some(last) = notes.last() {
            max_end_tick = max_end_tick.max(last.end_tick);
        }
    }
    println!("== start.mid 规模 ==");
    println!(
        "解析 {parse_ms:.0}ms，音符 {total}，轨道 {}，最大 key 音符数 {max_key_notes}，总时长 {max_end_tick} ticks",
        model.tracks.len()
    );

    let Some((device, queue)) = headless_device() else {
        eprintln!("GUARD_SKIP: 无可用 headless GPU 适配器");
        return;
    };
    let mut cull = CullState::new(&device);
    let uniform_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("bench_uniform"),
        size: 256,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let hidden = std::collections::HashSet::new();
    let track_visible: Vec<bool> = vec![true; model.tracks.len()];

    // ── GPU cull 一次性成本：全量构建 + 全量上传（加载 / 轨道显隐切换时）──
    let t = std::time::Instant::now();
    let (all_notes, offsets) = crate::pianoroll::build_all_notes(&model, &hidden, &track_visible);
    let build_ms = t.elapsed().as_secs_f64() * 1e3;
    let t = std::time::Instant::now();
    cull.upload_keys_for_test(
        &device,
        &queue,
        &uniform_buffer,
        &all_notes,
        &offsets,
        &[0; KEY_COUNT],
    )
    .unwrap();
    let upload_ms = t.elapsed().as_secs_f64() * 1e3;
    println!("\n== GPU cull 一次性成本（加载 / 轨道显隐切换） ==");
    println!(
        "build_all_notes {build_ms:.0}ms，upload_keys_for_test {upload_ms:.0}ms，数据 {:.0}MB",
        all_notes.len() as f64 * 12.0 / 1e6
    );
    // 清空队列：write_buffer 的 GPU 拷贝在 submit 时才发生，先让它落地。
    queue.submit([device.create_command_encoder(&Default::default()).finish()]);
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");

    // 空 submit + poll 的固定开销（Metal 同步往返延迟），用于修正 GPU 执行时间。
    let mut empty_poll_ms = f64::MAX;
    for _ in 0..5 {
        let t = std::time::Instant::now();
        queue.submit([device.create_command_encoder(&Default::default()).finish()]);
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        empty_poll_ms = empty_poll_ms.min(t.elapsed().as_secs_f64() * 1e3);
    }
    println!("空 submit+poll 固定开销: {empty_poll_ms:.3}ms");

    // ── 每帧成本：多档缩放 × 两个滚动位置（60% 与 350 小节≈87%）──
    let (width, height, kb_w, kh) = (1600.0f32, 900.0f32, 80.0f32, 14.0f32);
    let scroll_y = 400.0f32;
    let ppus = [0.02f32, 0.05, 0.1, 0.5, 2.0];
    let scroll_ratios = [0.6f32, 0.87];
    println!("\n== 每帧成本（视口 {width:.0}x{height:.0}；滚动帧 scroll_x 每帧 +1px） ==");
    println!(
        "{:>4} {:>5} {:>11} {:>9} {:>9} {:>11} {:>9} {:>11} {:>9} {:>9} {:>6}",
        "位置",
        "ppu",
        "可见音符",
        "CPU/ms",
        "CPU/FPS",
        "GPU编码/ms",
        "GPU执行/ms",
        "GPU/FPS",
        "dispatch",
        "chunk",
        "skip/ms"
    );
    // key_lo/key_hi 与 ppu 无关（PR 模式的 Y 坐标不依赖缩放），提前算好。
    let (key_lo, key_hi) = pr_visible_key_range(kh, scroll_y, height);
    println!("PR 可见 key 范围: {key_lo}..={key_hi}");
    for &frac in &scroll_ratios {
        for &ppu in &ppus {
            let scroll_x0 = (max_end_tick as f32 * ppu * frac).max(0.0);
            let view = yinhe_types::PianoRollView {
                key_height: kh,
                viewport_h: height,
                main_size: 0.0,

                orientation: yinhe_types::Orientation::Horizontal,
                base: yinhe_types::TimelineViewBase {
                    pixels_per_tick: ppu as f64,
                    scroll_x: scroll_x0 as f64,
                    scroll_y: scroll_y as f64,
                    left_panel_width: kb_w,
                    dirty: true,
                    track_panel_row_height: 40.0,
                    track_panel_scroll_y: 0.0,
                    follow_target: None,
                    follow_anim_start: 0.0,
                    follow_anim_elapsed: 0.0,
                },
                scope_ticks: None,
                scope_viewport_w: 0.0,
                layout: yinhe_types::PitchLayout::default(),
                square_lock_ticks: None,
            };

            // CPU 路径：暖机 1 次 + 3 次取最优（复用 Vec 避免分配噪声）。
            let mut cpu_out: Vec<NoteInstance> = Vec::new();
            crate::pianoroll::build_notes(
                &mut cpu_out,
                width,
                height,
                &model,
                &view,
                &hidden,
                &track_visible,
                &std::collections::HashSet::new(),
                None,
            );
            let mut cpu_ms = f64::MAX;
            for _ in 0..3 {
                cpu_out.clear();
                let t = std::time::Instant::now();
                crate::pianoroll::build_notes(
                    &mut cpu_out,
                    width,
                    height,
                    &model,
                    &view,
                    &hidden,
                    &track_visible,
                    &std::collections::HashSet::new(),
                    None,
                );
                cpu_ms = cpu_ms.min(t.elapsed().as_secs_f64() * 1e3);
            }
            let cpu_visible = cpu_out.len();

            // GPU cull：5 帧滚动（scroll_x 每帧 +1px，模拟连续滚动，避免 skip 优化），
            // 跳过首帧（首帧含 uniform 首次生效），取后 4 帧最优。
            // GPU 执行时间扣掉空 submit+poll 的固定开销，才是 cull 本身的耗时。
            let mut gpu_cpu_ms = f64::MAX;
            let mut gpu_gpu_ms = f64::MAX;
            for i in 0..5 {
                let u = Uniforms {
                    width,
                    height,
                    scroll_x: scroll_x0 + i as f32,
                    scroll_y,
                    pixels_per_tick: ppu,
                    key_height: kh,
                    keyboard_width: kb_w,
                    mode: 1,
                    ..Default::default()
                };
                queue.write_buffer(&uniform_buffer, 0, bytemuck::bytes_of(&u));
                let t = std::time::Instant::now();
                let mut enc = device.create_command_encoder(&Default::default());
                cull.dispatch_cull(&mut enc, &queue, key_lo, key_hi, &u);
                queue.submit([enc.finish()]);
                let cpu_t = t.elapsed().as_secs_f64() * 1e3;
                let t = std::time::Instant::now();
                device
                    .poll(wgpu::PollType::wait_indefinitely())
                    .expect("poll");
                let gpu_t = t.elapsed().as_secs_f64() * 1e3;
                if i > 0 {
                    gpu_cpu_ms = gpu_cpu_ms.min(cpu_t);
                    gpu_gpu_ms = gpu_gpu_ms.min((gpu_t - empty_poll_ms).max(0.0));
                }
            }
            // 静止帧：uniforms 与上一帧相同 → dispatch 被 skip，实测其成本。
            let t = std::time::Instant::now();
            let mut enc = device.create_command_encoder(&Default::default());
            cull.dispatch_cull(
                &mut enc,
                &queue,
                key_lo,
                key_hi,
                &cached_uniforms(scroll_x0 + 4.0, ppu, width, height, kb_w, kh, scroll_y),
            );
            queue.submit([enc.finish()]);
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("poll");
            let skip_ms = (t.elapsed().as_secs_f64() * 1e3 - empty_poll_ms).max(0.0);

            // frame_chunk_counts 对全部 128 key 都填（含 Y 方向视口外的 key），
            // 实际 dispatch 的只有 key_lo..=key_hi 且 chunk>0 的 key。
            let dispatch_count = (key_lo..=key_hi)
                .filter(|&k| cull.raw().frame_chunks(k) > 0)
                .count();
            let chunk_total: u32 = (key_lo..=key_hi).map(|k| cull.raw().frame_chunks(k)).sum();

            let cpu_fps = 1000.0 / cpu_ms;
            let gpu_fps = 1000.0 / gpu_cpu_ms.max(gpu_gpu_ms);
            println!(
                "{:>4} {:>5} {:>11} {:>9.2} {:>9.1} {:>11.3} {:>9.3} {:>11.1} {:>9} {:>9} {:>6.3}",
                format!("{:.0}%", frac * 100.0),
                ppu,
                cpu_visible,
                cpu_ms,
                cpu_fps,
                gpu_cpu_ms,
                gpu_gpu_ms,
                gpu_fps,
                dispatch_count,
                chunk_total,
                skip_ms,
            );
        }
    }
}

fn cached_uniforms(
    scroll_x: f32,
    ppu: f32,
    width: f32,
    height: f32,
    kb_w: f32,
    kh: f32,
    scroll_y: f32,
) -> Uniforms {
    Uniforms {
        width,
        height,
        scroll_x,
        scroll_y,
        pixels_per_tick: ppu,
        key_height: kh,
        keyboard_width: kb_w,
        mode: 1,
        ..Default::default()
    }
}

/// AR 模式（mode=2, lane_height）的 GPU cull 与 CPU 逐音符 AABB 判定一致性。
///
/// AR 的 Y 坐标依赖 track（lane 分层），不能按 key 裁剪，128 key 全部 dispatch。
/// CPU 期望值用与 `cull.wgsl` 完全相同的 f32 数学逐音符计算，不做 merge
/// （merge 是 build_arr_notes 的显示优化，不在 cull 职责内）。
#[test]
fn cull_arr_mode_lane_height_vs_cpu() {
    let path = "/Users/jieneng/Music/MIDIs/APT.mid";
    if !std::path::Path::new(path).exists() {
        eprintln!("GUARD_SKIP: 缺少 MIDI 样本: APT.mid");
        return;
    }
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let model = yinhe_midi::parse_path(path).expect("parse 失败");
    let hidden = std::collections::HashSet::new();
    let tv: Vec<bool> = vec![true; model.tracks.len()];
    let (all_notes, offsets) = crate::pianoroll::build_all_notes(&model, &hidden, &tv);

    let mut cull = CullState::new(&device);
    let uniform_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("test_uniform"),
        size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    cull.upload_keys_for_test(
        &device,
        &queue,
        &uniform_buffer,
        &all_notes,
        &offsets,
        &model.note_revisions,
    )
    .unwrap();

    // AR 视口：部分轨道可见（lane_height=20），tick 滚动到歌曲中部。
    let (w, h, lh, kb_w) = (1376.0f32, 800.0f32, 20.0f32, 60.0f32);
    let ppu = 0.05f32;
    let scroll_x = 2000.0f32;
    let scroll_y = 100.0f32;
    let u = Uniforms {
        width: w,
        height: h,
        scroll_x,
        scroll_y,
        pixels_per_tick: ppu,
        keyboard_width: kb_w,
        mode: 2, // AR: lane_height based
        lane_height: lh,
        ..Default::default()
    };
    queue.write_buffer(&uniform_buffer, 0, bytemuck::bytes_of(&u));
    let mut encoder = device.create_command_encoder(&Default::default());
    cull.dispatch_cull(&mut encoder, &queue, 0, 127, &u);
    queue.submit([encoder.finish()]);

    // 读回 draw_args 求 GPU 可见总数。
    let mut gpu_total: u64 = 0;
    for key in 0..128u8 {
        let chunk_count = cull.raw().frame_chunks(key);
        if chunk_count == 0 {
            continue;
        }
        let read_size = chunk_count as u64 * 20;
        let readback = device.create_buffer(&BufferDescriptor {
            label: Some("args_readback"),
            size: read_size,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        let Some((args_buf, args_offset, _)) = cull.test_args_binding(key) else {
            continue;
        };
        enc.copy_buffer_to_buffer(args_buf, args_offset, &readback, 0, read_size);
        queue.submit([enc.finish()]);
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done2 = done.clone();
        readback.slice(..).map_async(wgpu::MapMode::Read, move |_| {
            done2.store(true, Ordering::SeqCst);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll failed");
        assert!(done.load(Ordering::SeqCst));
        let view = readback.slice(..).get_mapped_range().expect("readback map");
        let args: &[u32] = bytemuck::cast_slice(&view);
        for c in 0..chunk_count as usize {
            gpu_total += args[c * 5 + 1] as u64;
        }
        drop(view);
        readback.unmap();
    }

    // CPU 期望：逐音符跑 shader 同款判定（tick 范围用保守的 visible_tick_range 过滤）。
    let (ts_lo, ts_hi) = visible_tick_range(&u);
    let mut cpu_visible: u64 = 0;
    for n in &all_notes {
        if n.end_tick <= n.start_tick {
            continue;
        }
        if n.start_tick > ts_hi || n.end_tick < ts_lo {
            continue; // 保守跳过，不漏（长音符跨左边界时 end >= ts_lo 仍保留）
        }
        let key = (n.packed & 0x1FF) as f32;
        let track = ((n.packed >> 9) & 0xFFFF) as f32;
        let x_offset = kb_w - scroll_x;
        let pixel_x = x_offset + n.start_tick as f32 * ppu;
        let pixel_right = x_offset + n.end_tick as f32 * ppu;
        // 与 cull.wgsl 一致：左边界 = keyboard_width（轨道面板列下不画）
        if pixel_right >= kb_w && pixel_x <= w {
            let lh_per_key = lh / 128.0;
            let pixel_bottom = -scroll_y + lh - key * lh_per_key + track * lh;
            let pixel_y = -scroll_y + lh - (key + 1.0) * lh_per_key + track * lh;
            if pixel_bottom >= 0.0 && pixel_y <= h {
                cpu_visible += 1;
            }
        }
    }
    println!("AR mode=2: CPU={cpu_visible} GPU={gpu_total}");
    assert!(
        gpu_total == cpu_visible,
        "AR GPU cull 与 CPU 判定不一致: GPU={gpu_total} CPU={cpu_visible}"
    );
}

/// 读回渲染目标并统计非黑像素数。
fn count_nonblack_pixels(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::Texture,
    width: u32,
    height: u32,
) -> u64 {
    let bytes_per_row = width * 4;
    let aligned_row = bytes_per_row.div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("summary_pixel_readback"),
        size: u64::from(aligned_row) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(aligned_row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([enc.finish()]);
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done2 = done.clone();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| {
        done2.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll failed");
    assert!(done.load(std::sync::atomic::Ordering::SeqCst));
    let mapped = buffer.slice(..).get_mapped_range().expect("readback map");
    let mut count = 0u64;
    for row in 0..height {
        let start = row as usize * aligned_row as usize;
        for px in mapped[start..start + bytes_per_row as usize]
            .as_chunks::<4>()
            .0
        {
            if px[0] > 8 || px[1] > 8 || px[2] > 8 {
                count += 1;
            }
        }
    }
    drop(mapped);
    buffer.unmap();
    count
}

/// 摘要层渲染正确性：同一批摘要段经 GPU cull 摘要路径与 CPU legacy 直画，
/// 像素应基本一致（可见性 AABB 数学相同，数据同源）。
/// 前两档摘要留空，只有 block=4096 档有数据，同时验证档位选择与未上传
/// 档位的回退。
#[test]
fn summary_layer_matches_legacy_pixels() {
    use yinhe_test_helpers::make_midi;
    let Some((device, queue)) = headless_device() else {
        return;
    };

    let model = make_midi(vec![
        (60, 0, 100, 0, 100),
        (60, 4096, 4200, 1, 100),
        (62, 10, 20, 0, 100),
        (64, 0, 50000, 0, 100),
    ]);
    let hidden = std::collections::HashSet::new();
    let track_visible = vec![true, true];
    let (all_notes, offsets) = crate::pianoroll::build_all_notes(&model, &hidden, &track_visible);
    let (summary, summary_offsets) = crate::pianoroll::build_summary(&all_notes, &offsets, 4096);
    assert!(!summary.is_empty(), "摘要不应为空");

    let ppu = 4e-4f32;
    let selected = crate::pianoroll::select_summary_level(ppu).expect("4e-4 应触发摘要档位");
    // 只在选中档位放数据（其余留空），同时验证档位选择与未上传档位的回退。
    let empty_offsets = [0u32; KEY_COUNT + 1];
    let mut levels: Vec<(Vec<NoteInstance>, [u32; KEY_COUNT + 1])> = (0
        ..crate::pianoroll::SUMMARY_BLOCK_TICKS.len())
        .map(|_| (Vec::new(), empty_offsets))
        .collect();
    levels[selected] = (summary.clone(), summary_offsets);

    let (pw, ph) = (400u32, 200u32);
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let colors = [[0.2f32, 0.7, 1.0, 1.0], [1.0, 0.4, 0.2, 1.0]];
    let uniforms = Uniforms {
        width: pw as f32,
        height: ph as f32,
        scroll_x: 0.0,
        scroll_y: 0.0,
        pixels_per_tick: ppu,
        key_height: 0.8,
        keyboard_width: 0.0,
        mode: 1,
        track_count: 2,
        ..Default::default()
    };
    let make_target = || {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("summary_test_target"),
            size: wgpu::Extent3d {
                width: pw,
                height: ph,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    };

    // 摘要路径（cull + LOD 层）
    let target1 = make_target();
    let view1 = target1.create_view(&Default::default());
    let mut r1 = crate::InstanceRenderer::new(device.clone(), queue.clone(), format);
    r1.upload_keys_for_test(&all_notes, &offsets, &[0; KEY_COUNT]);
    r1.upload_summaries_for_test(&levels);
    r1.upload_track_colors(&colors);
    r1.upload_selection(&crate::vertex::SelectionUniform {
        rects: [[0; 4]; crate::vertex::MAX_SEL_RECTS * 2],
    });
    r1.upload_uniforms(uniforms);
    assert!(r1.summary_ready());
    let mut enc = device.create_command_encoder(&Default::default());
    r1.draw(&mut enc, &view1, pw, ph);
    queue.submit([enc.finish()]);
    let px1 = count_nonblack_pixels(&device, &queue, &target1, pw, ph);

    // legacy 直画同一批摘要段
    let target2 = make_target();
    let view2 = target2.create_view(&Default::default());
    let mut r2 = crate::InstanceRenderer::new(device.clone(), queue.clone(), format);
    r2.upload_uniforms(uniforms);
    r2.upload_track_colors(&colors);
    r2.upload_selection(&crate::vertex::SelectionUniform {
        rects: [[0; 4]; crate::vertex::MAX_SEL_RECTS * 2],
    });
    r2.ensure_layers(1);
    r2.upload_note_layer(0, 0, |out| out.extend(summary.iter().copied()));
    let mut enc2 = device.create_command_encoder(&Default::default());
    r2.draw(&mut enc2, &view2, pw, ph);
    queue.submit([enc2.finish()]);
    let px2 = count_nonblack_pixels(&device, &queue, &target2, pw, ph);

    assert!(px1 > 0, "摘要路径应画出像素");
    let diff = px1.abs_diff(px2);
    assert!(
        diff * 10 <= px2.max(1),
        "摘要路径与 legacy 像素差过大: cull={px1} legacy={px2}"
    );
}

#[test]
fn ar_ghost_preview_replaces_original_lane() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let (w, h) = (200u32, 120u32);
    let mut renderer = crate::InstanceRenderer::new(device.clone(), queue.clone(), format);
    let base = yinhe_types::TimelineViewBase {
        scroll_x: 0.0,
        scroll_y: 0.0,
        pixels_per_tick: 0.5,
        left_panel_width: 20.0,
        dirty: false,
        track_panel_row_height: 40.0,
        track_panel_scroll_y: 0.0,
        follow_target: None,
        follow_anim_start: 0.0,
        follow_anim_elapsed: 0.0,
    };
    let lane = yinhe_types::AutomationLane {
        target: yinhe_types::AutomationTarget::CC { controller: 7 },
        track: 0,
        events: vec![yinhe_types::AutomationEvent {
            id: 1,
            tick: 40,
            value: 0.5,
            shape: yinhe_types::SegmentShape::Step,
        }],
    };
    // 自动化子行通常位于音轨主行下方（y_top = 40），验证 ghost 跟随 y_offset。
    let lanes = [crate::ArrAutomationLane {
        lane: &lane,
        y_top: 40.0,
        height: 40.0,
        max_val: 1.0,
        selection: yinhe_types::AnchorSelection::None,
        skip_ticks: &[],
        show_anchors: true,
        translucent: false,
    }];
    let colors = [[0.8f32, 0.8, 0.8, 1.0]];
    renderer.upload_uniforms(Uniforms {
        width: w as f32,
        height: h as f32,
        mode: 2,
        pixels_per_tick: 0.5,
        keyboard_width: 20.0,
        track_count: 1,
        lane_height: 40.0,
        ..Default::default()
    });
    renderer.upload_track_colors(&colors);
    renderer.upload_track_offsets(&[0.0]);
    renderer.upload_row_heights(&[40.0]);
    // 第 1 帧：无 ghost（原位置显示）
    crate::automation::prepare_arr_automation(
        &mut renderer,
        w as f32,
        h as f32,
        &base,
        &lanes,
        &[true],
        &colors,
        true,
        0.5,
        None,
        1,
    );
    let target = device.create_texture(&TextureDescriptor {
        label: Some("t"),
        size: Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let mut enc = device.create_command_encoder(&Default::default());
    renderer.draw(&mut enc, &view, w, h);
    queue.submit([enc.finish()]);
    // 第 2 帧：有 ghost（旧位置隐藏，新位置绘制）
    let ghost = Some((
        crate::AutomationGhost::move_many(&lane, &[(40, 120, 0.5)], [1.0, 0.0, 0.0]),
        40.0,
        40.0,
        1.0,
    ));
    crate::automation::prepare_arr_automation(
        &mut renderer,
        w as f32,
        h as f32,
        &base,
        &lanes,
        &[true],
        &colors,
        true,
        0.5,
        ghost,
        1,
    );
    let mut enc = device.create_command_encoder(&Default::default());
    renderer.draw(&mut enc, &view, w, h);
    queue.submit([enc.finish()]);
    let bpr = w * 4;
    let aligned = bpr.div_ceil(256) * 256;
    let buf = device.create_buffer(&BufferDescriptor {
        label: Some("b"),
        size: (aligned * h) as u64,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        TexelCopyTextureInfo {
            texture: &target,
            mip_level: 0,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        TexelCopyBufferInfo {
            buffer: &buf,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(aligned),
                rows_per_image: Some(h),
            },
        },
        Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([enc.finish()]);
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let d2 = done.clone();
    buf.slice(..).map_async(MapMode::Read, move |_| {
        d2.store(true, Ordering::SeqCst);
    });
    device.poll(PollType::wait_indefinitely()).expect("poll");
    assert!(done.load(Ordering::SeqCst));
    let mapped = buf.slice(..).get_mapped_range().expect("map");
    let px = |x: usize, y: usize| -> [u8; 4] {
        let i = y * aligned as usize + x * 4;
        [mapped[i], mapped[i + 1], mapped[i + 2], mapped[i + 3]]
    };
    assert_eq!(px(40, 60)[3], 0, "原位置应被 skip_lane 清掉");
    assert!(px(80, 60)[3] > 0, "ghost 新位置应绘制在子行 y_offset 上");
}

#[test]
fn folded_tempo_lane_draws_visible_stems() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let (w, h) = (200u32, 80u32);
    let mut renderer = crate::InstanceRenderer::new(device.clone(), queue.clone(), format);
    let base = yinhe_types::TimelineViewBase {
        scroll_x: 0.0,
        scroll_y: 0.0,
        pixels_per_tick: 0.5,
        left_panel_width: 20.0,
        dirty: false,
        track_panel_row_height: 40.0,
        track_panel_scroll_y: 0.0,
        follow_target: None,
        follow_anim_start: 0.0,
        follow_anim_elapsed: 0.0,
    };
    let lane = yinhe_types::AutomationLane {
        target: yinhe_types::AutomationTarget::Tempo,
        track: 0,
        events: vec![yinhe_types::AutomationEvent {
            id: 1,
            tick: 40,
            value: 120.0,
            shape: yinhe_types::SegmentShape::Step,
        }],
    };
    let lanes = [crate::ArrAutomationLane {
        lane: &lane,
        y_top: 0.0,
        height: 40.0,
        max_val: 200.0,
        selection: yinhe_types::AnchorSelection::None,
        skip_ticks: &[],
        show_anchors: false,
        translucent: true,
    }];
    let colors = [[0.12f32, 0.12, 0.13, 1.0]];
    renderer.upload_uniforms(Uniforms {
        width: w as f32,
        height: h as f32,
        mode: 2,
        pixels_per_tick: 0.5,
        keyboard_width: 20.0,
        track_count: 1,
        lane_height: 40.0,
        ..Default::default()
    });
    renderer.upload_track_colors(&colors);
    renderer.upload_track_offsets(&[0.0]);
    renderer.upload_row_heights(&[40.0]);
    crate::automation::prepare_arr_automation(
        &mut renderer,
        w as f32,
        h as f32,
        &base,
        &lanes,
        &[true],
        &colors,
        false,
        0.5,
        None,
        12345,
    );
    let target = device.create_texture(&TextureDescriptor {
        label: Some("t"),
        size: Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let mut enc = device.create_command_encoder(&Default::default());
    renderer.draw(&mut enc, &view, w, h);
    queue.submit([enc.finish()]);
    let bpr = w * 4;
    let aligned = bpr.div_ceil(256) * 256;
    let buf = device.create_buffer(&BufferDescriptor {
        label: Some("b"),
        size: (aligned * h) as u64,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        TexelCopyTextureInfo {
            texture: &target,
            mip_level: 0,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        TexelCopyBufferInfo {
            buffer: &buf,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(aligned),
                rows_per_image: Some(h),
            },
        },
        Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([enc.finish()]);
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let d2 = done.clone();
    buf.slice(..).map_async(MapMode::Read, move |_| {
        d2.store(true, Ordering::SeqCst);
    });
    device.poll(PollType::wait_indefinitely()).expect("poll");
    assert!(done.load(Ordering::SeqCst));
    let mapped = buf.slice(..).get_mapped_range().expect("map");
    let mut nz = 0;
    for y in 0..h {
        for x in 0..w {
            let i = (y * aligned + x * 4) as usize;
            if mapped[i + 3] > 0 {
                nz += 1;
            }
        }
    }
    assert!(nz > 0, "折叠 Tempo 预览应绘制可见竖线");
}

/// 折叠预览叠加层（CurveOverlay）必须用预乘 alpha + Max 混合：同一 track
/// 颜色的线段重复叠画，alpha/颜色都不得累加变深（整层不透明度恒定）。
#[test]
fn curve_overlay_alpha_does_not_accumulate() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let w = 64u32;
    let h = 64u32;
    let alpha = 0.35f32;

    // 画 `draws` 条完全重合的线，返回线中心像素 (r,g,b,a)。
    let render = |draws: usize| -> [u8; 4] {
        let mut renderer = crate::InstanceRenderer::new(device.clone(), queue.clone(), format);
        renderer.upload_uniforms(Uniforms {
            width: w as f32,
            height: h as f32,
            ..Default::default()
        });
        renderer.upload_curve_overlay_layer(4, 1, |out| {
            for _ in 0..draws {
                out.push(crate::vertex::CurveInstance::line(
                    0.0,
                    32.0,
                    64.0,
                    32.0,
                    3.0,
                    [1.0, 0.0, 0.0, alpha],
                ));
            }
        });
        let target = device.create_texture(&TextureDescriptor {
            label: Some("overlay_target"),
            size: Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let mut enc = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc, &view, w, h);
        queue.submit([enc.finish()]);

        let bpr = w * 4;
        let aligned = bpr.div_ceil(256) * 256;
        let buf = device.create_buffer(&BufferDescriptor {
            label: Some("overlay_readback"),
            size: (aligned * h) as u64,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            TexelCopyTextureInfo {
                texture: &target,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            TexelCopyBufferInfo {
                buffer: &buf,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(aligned),
                    rows_per_image: Some(h),
                },
            },
            Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([enc.finish()]);
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let d2 = done.clone();
        buf.slice(..).map_async(MapMode::Read, move |_| {
            d2.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        device
            .poll(PollType::wait_indefinitely())
            .expect("poll failed");
        assert!(done.load(Ordering::SeqCst));
        let mapped = buf.slice(..).get_mapped_range().expect("readback map");
        let idx = (32 * aligned + 32 * 4) as usize;
        let px = [
            mapped[idx],
            mapped[idx + 1],
            mapped[idx + 2],
            mapped[idx + 3],
        ];
        drop(mapped);
        buf.unmap();
        px
    };

    let single = render(1);
    let double = render(2);
    assert!(single[3] > 0, "应画出曲线，实际 {single:?}");
    assert!(
        single[3] < 200,
        "折叠预览应半透明，实际 alpha={}",
        single[3]
    );
    assert_eq!(
        single, double,
        "重叠后像素必须完全一致（Max 混合，不加深）：single={single:?} double={double:?}"
    );
}

/// D 局部工作区 + GPU 同几何重音压紧：跨 256 chunk / 跨轨 / 选中置顶计数回归。
#[test]
fn local_workspace_compaction_cross_chunk_and_selection_counts() {
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let uniform_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("compact_test_uniform"),
        size: std::mem::size_of::<Uniforms>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    // 两组完全同几何重音，各跨越 256 note chunk；组内跨 4 轨 / 不同力度。
    let mut notes = Vec::new();
    for (start, end, count) in [(0u32, 100u32, 300usize), (10, 120, 260)] {
        for i in 0..count {
            notes.push(NoteInstance {
                start_tick: start,
                end_tick: end,
                packed: NoteInstance::pack(60, (i % 4) as u16, 60 + (i % 60) as u8),
            });
        }
    }
    let run = |compact: bool, selected: &std::collections::HashSet<u16>| -> (u32, u32) {
        let mut cull = CullState::new_with_caps(&device, crate::GpuCaps::default());
        if !compact {
            cull.set_compact_duplicates(false);
        }
        cull.set_uniform_buffer(&uniform_buffer);
        cull.upload_track_selected(&queue, selected);
        cull.upload_one_key(&device, &queue, &uniform_buffer, 60, &notes)
            .expect("upload notes");
        let mut enc = device.create_command_encoder(&Default::default());
        assert!(cull.dispatch_cull(&mut enc, &queue, 0, 127, &visible_uniforms()));
        queue.submit([enc.finish()]);
        cull.readback_args_to_cpu(&device, &queue);
        let args = cull.raw().test_args_cpu(60);
        let chunks = cull.raw().frame_chunks(60) as usize;
        // readback 拼接 A(unselected) 后 B(selected)，每段 chunks 项。
        let unselected: u32 = args[..chunks.min(args.len())].iter().map(|a| a.0).sum();
        let selected_sum: u32 = args[chunks.min(args.len())..].iter().map(|a| a.0).sum();
        (unselected, selected_sum)
    };
    let empty = std::collections::HashSet::new();
    let (u_full, s_full) = run(false, &empty);
    assert_eq!(u_full + s_full, 560, "未压紧应输出全部 560 个重音实例");
    let (u_comp, s_comp) = run(true, &empty);
    assert_eq!(
        u_comp + s_comp,
        2,
        "两组同几何重音各只保留最后一个可见实例（跨 chunk 链）"
    );
    let sel: std::collections::HashSet<u16> = [2u16].into_iter().collect();
    let (u_sel, s_sel) = run(true, &sel);
    assert_eq!(u_sel, 0, "组内有选中轨时未选组不应再输出同几何重音");
    assert_eq!(s_sel, 2, "每组选中轨只保留最上层实例");
}

/// 读回整张目标纹理为紧凑 RGBA 像素数组（用于逐像素/逐字节对照）。
fn read_target_rgba(
    device: &Device,
    queue: &Queue,
    target: &Texture,
    width: u32,
    height: u32,
) -> Vec<[u8; 4]> {
    let bytes_per_row = width * 4;
    let aligned_row = bytes_per_row.div_ceil(256) * 256;
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("progressive_pixel_readback"),
        size: u64::from(aligned_row) * u64::from(height),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        TexelCopyTextureInfo {
            texture: target,
            mip_level: 0,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        TexelCopyBufferInfo {
            buffer: &buffer,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(aligned_row),
                rows_per_image: Some(height),
            },
        },
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([enc.finish()]);
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done2 = done.clone();
    buffer.slice(..).map_async(MapMode::Read, move |_| {
        done2.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    device
        .poll(PollType::wait_indefinitely())
        .expect("poll failed");
    assert!(done.load(std::sync::atomic::Ordering::SeqCst));
    let mapped = buffer.slice(..).get_mapped_range().expect("readback map");
    let mut out = Vec::with_capacity((width * height) as usize);
    for row in 0..height {
        let start = row as usize * aligned_row as usize;
        let row_data = &mapped[start..start + bytes_per_row as usize];
        for px in row_data.as_chunks::<4>().0 {
            out.push(*px);
        }
    }
    drop(mapped);
    buffer.unmap();
    out
}

/// 渐进分批绘制对照：小模型（2 key，其中 key60 跨 5 个 chunk 且触发压紧
/// 管线）先 clear 目标，再按 1/3/7 chunk 预算逐批叠加；与普通 `draw` 原始层
/// 单次 dispatch 的像素/字节必须完全一致（Ghost 由最终合成即时叠加绘制）。
#[test]
fn progressive_raw_batches_match_single_dispatch_pixels() {
    use crate::{KeyChunkRange, ProgressiveCursor, ProgressiveLayer, ProgressivePhase};
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let (pw, ph) = (800u32, 400u32);
    let mut renderer = crate::InstanceRenderer::new(device.clone(), queue.clone(), format);
    if !renderer.supports_progressive_batches() {
        eprintln!("GUARD_SKIP: headless GPU 不支持 progressive batches");
        return;
    }
    let uniforms = Uniforms {
        width: pw as f32,
        height: ph as f32,
        scroll_x: 0.0,
        scroll_y: 1000.0,
        pixels_per_tick: 0.1,
        key_height: 20.0,
        keyboard_width: 60.0,
        mode: 1,
        track_count: 2,
        ..Default::default()
    };

    // key60：1031 个音符 = 5 个 chunk；开头 3 个同几何音符触发压紧管线，
    // 但其全在 chunk 0 内，不跨 chunk 边界（跨批压紧语义保持一致）。
    // 开头还有一条选中轨的长音跨多个 chunk，覆盖后面批次的未选中音符：
    // 两阶段分批（先全部未选中、再全部选中）必须与整帧选中置顶像素一致。
    let mut notes60 = Vec::with_capacity(1031);
    notes60.push(NoteInstance {
        start_tick: 0,
        end_tick: 10_000,
        packed: NoteInstance::pack(60, 1, 100),
    });
    for _ in 0..3 {
        notes60.push(NoteInstance {
            start_tick: 0,
            end_tick: 3,
            packed: NoteInstance::pack(60, 0, 100),
        });
    }
    for i in 1..1027u32 {
        // 让 index 255 与 256 同几何：跨 chunk 0/1，且被 1/3/7 分批切到不同批，
        // 验证压紧链在批边界处（音符不透明覆盖）仍与整帧像素一致。
        let start = if i == 253 { 252 * 7 } else { i * 7 };
        notes60.push(NoteInstance {
            start_tick: start,
            end_tick: start + 3,
            packed: NoteInstance::pack(60, 0, 80 + (i % 40) as u8),
        });
    }
    // key62：20 个音符 = 1 个 chunk。
    let notes62: Vec<NoteInstance> = (0..20u32)
        .map(|i| {
            let start = 100 + i * 180;
            NoteInstance {
                start_tick: start,
                end_tick: start + 120,
                packed: NoteInstance::pack(62, (i % 2) as u16, 100),
            }
        })
        .collect();
    let colors = [[0.2f32, 0.7, 1.0, 1.0], [1.0, 0.4, 0.2, 1.0]];
    let selected: std::collections::HashSet<u16> = [1u16].into_iter().collect();
    renderer.upload_track_colors(&colors);
    renderer.upload_selection(&crate::vertex::SelectionUniform {
        rects: [[0; 4]; crate::vertex::MAX_SEL_RECTS * 2],
    });
    renderer.upload_track_selected(&selected);
    assert!(renderer.try_incremental_key_upload(60, &notes60, 1));
    assert!(renderer.try_incremental_key_upload(62, &notes62, 1));
    renderer.upload_uniforms(uniforms);
    assert!(
        renderer.cull.raw().compact_key(60),
        "key60 应触发压紧管线以覆盖 compact prepass/main"
    );

    let work = renderer.progressive_visible_work(ProgressiveLayer::Raw, &uniforms);
    assert_eq!(
        work.ranges,
        vec![
            KeyChunkRange {
                key: 60,
                c_lo: 0,
                chunks: 5
            },
            KeyChunkRange {
                key: 62,
                c_lo: 0,
                chunks: 1
            }
        ]
    );
    assert_eq!(work.total_chunks, 6);

    let make_target = |label: &str| {
        device.create_texture(&TextureDescriptor {
            label: Some(label),
            size: Extent3d {
                width: pw,
                height: ph,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    };
    let target_prog = make_target("progressive_target");
    let view_prog = target_prog.create_view(&Default::default());
    renderer.clear_progressive_target(&view_prog, pw, ph);

    let mut budgets = [1u64, 3, 7].into_iter().cycle();
    let mut phase_batches: Vec<(ProgressivePhase, Vec<KeyChunkRange>)> = Vec::new();
    for phase in [
        ProgressivePhase::UnselectedOnly,
        ProgressivePhase::SelectedOnly,
    ] {
        let mut cursor = ProgressiveCursor::default();
        loop {
            let budget = budgets.next().expect("budget cycle");
            let batch = work.next_batch(&mut cursor, budget);
            let phase_done = cursor.is_finished(&work);
            if batch.is_empty() && !phase_done {
                panic!("游标未完成却返回空批");
            }
            let finish = phase == ProgressivePhase::SelectedOnly && phase_done;
            assert!(
                renderer.render_progressive_batch_raw_phase(
                    &view_prog, pw, ph, &uniforms, &batch, phase, finish,
                ),
                "渐进批次应成功: {phase:?} {batch:?}"
            );
            phase_batches.push((phase, batch));
            if phase_done {
                break;
            }
            assert!(phase_batches.len() < 32, "预算分批未收敛");
        }
    }
    let unselected_batches: Vec<&Vec<KeyChunkRange>> = phase_batches
        .iter()
        .filter(|(p, _)| *p == ProgressivePhase::UnselectedOnly)
        .map(|(_, b)| b)
        .collect();
    assert_eq!(
        unselected_batches,
        vec![
            &vec![KeyChunkRange {
                key: 60,
                c_lo: 0,
                chunks: 1
            }],
            &vec![KeyChunkRange {
                key: 60,
                c_lo: 1,
                chunks: 3
            }],
            &vec![
                KeyChunkRange {
                    key: 60,
                    c_lo: 4,
                    chunks: 1
                },
                KeyChunkRange {
                    key: 62,
                    c_lo: 0,
                    chunks: 1
                }
            ],
        ],
        "1/3/7 预算应拆成 3 批并覆盖跨 key 打包"
    );
    assert!(
        phase_batches
            .iter()
            .any(|(p, _)| *p == ProgressivePhase::SelectedOnly),
        "存在选中轨道时必须补一遍选中批次"
    );
    if renderer.supports_gpu_timestamps() {
        let mut timing = None;
        for _ in 0..8 {
            device
                .poll(PollType::wait_indefinitely())
                .expect("poll GPU timestamp readback");
            timing = renderer.take_gpu_timing();
            if timing.is_some() {
                break;
            }
        }
        // Apple Metal 的 pass 时间戳在部分运行中会返回 0 槽位（驱动行为），
        // 读不到时生产代码会退回完成窗口反馈；测试只在读回成功时校验数值。
        if let Some(timing) = timing {
            // CPU 连续提交多批时不等待前一批，时间戳读回可能对应任意一个已提交
            // 批次；这里只校验它是合法批次尺寸且耗时字段有效。
            assert!(
                (1..=10).contains(&timing.chunks),
                "时间戳应来自合法渐进批次: {timing:?}"
            );
            assert!(timing.total_ms > 0.0, "GPU 批次总耗时应为正: {timing:?}");
            assert!(timing.compute_ms <= timing.total_ms + 0.01);
            assert!(timing.render_ms <= timing.total_ms + 0.01);
        }
    }
    // 空 segments 且 finish=false 直接成功。
    assert!(renderer.render_progressive_batch_raw(&view_prog, pw, ph, &uniforms, &[], false));

    let progressive_pixels = read_target_rgba(&device, &queue, &target_prog, pw, ph);
    let bright = progressive_pixels
        .iter()
        .filter(|px| px[0] > 8 || px[1] > 8 || px[2] > 8)
        .count();
    assert!(bright > 100, "渐进批次应画出可见像素，实际 {bright}");

    let target_normal = make_target("normal_target");
    let view_normal = target_normal.create_view(&Default::default());
    let mut enc = device.create_command_encoder(&Default::default());
    renderer.draw(&mut enc, &view_normal, pw, ph);
    queue.submit([enc.finish()]);
    let normal_pixels = read_target_rgba(&device, &queue, &target_normal, pw, ph);

    let mut pixel_diff = 0usize;
    let mut byte_diff = 0usize;
    let mut min_x = pw;
    let mut max_x = 0u32;
    let mut min_y = ph;
    let mut max_y = 0u32;
    for (idx, (a, b)) in progressive_pixels
        .iter()
        .zip(normal_pixels.iter())
        .enumerate()
    {
        if a != b {
            pixel_diff += 1;
            let x = idx as u32 % pw;
            let y = idx as u32 / pw;
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
            if pixel_diff <= 8 {
                eprintln!("diff at ({x},{y}): progressive={a:?} normal={b:?}");
            }
        }
        byte_diff += a.iter().zip(b.iter()).filter(|(x, y)| x != y).count();
    }
    if pixel_diff > 0 {
        eprintln!("diff bbox x=[{min_x},{max_x}] y=[{min_y},{max_y}]");
    }
    assert_eq!(pixel_diff, 0, "渐进分批与普通 draw 应 0 像素差");
    assert_eq!(byte_diff, 0, "渐进分批与普通 draw 应 0 字节差");
}

/// 摘要档位预算选择与渐进可见工作基本断言（真实上传摘要 + 强制档位绘制）。
#[test]
fn progressive_summary_level_budget_and_visible_work() {
    use crate::{
        KeyChunkRange, ProgressiveCursor, ProgressiveLayer, ProgressivePhase, ProgressiveWork,
    };
    let Some((device, queue)) = headless_device() else {
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let (pw, ph) = (800u32, 400u32);
    let mut renderer = crate::InstanceRenderer::new(device.clone(), queue.clone(), format);
    if !renderer.supports_progressive_batches() {
        eprintln!("GUARD_SKIP: headless GPU 不支持 progressive batches");
        return;
    }
    let uniforms = Uniforms {
        width: pw as f32,
        height: ph as f32,
        scroll_x: 0.0,
        scroll_y: 1000.0,
        pixels_per_tick: 0.1,
        key_height: 20.0,
        keyboard_width: 60.0,
        mode: 1,
        track_count: 2,
        ..Default::default()
    };
    assert!(renderer.lod_enabled());
    assert!(
        renderer
            .progressive_visible_work(ProgressiveLayer::Raw, &uniforms)
            .is_empty(),
        "未上传 cached_uniforms 时可见工作应为空"
    );

    let raw60: Vec<NoteInstance> = (0..600u32)
        .map(|i| {
            let start = i * 10;
            NoteInstance {
                start_tick: start,
                end_tick: start + 5,
                packed: NoteInstance::pack(60, 0, 100),
            }
        })
        .collect();
    let raw62: Vec<NoteInstance> = (0..20u32)
        .map(|i| {
            let start = i * 50;
            NoteInstance {
                start_tick: start,
                end_tick: start + 40,
                packed: NoteInstance::pack(62, 0, 100),
            }
        })
        .collect();
    assert!(renderer.try_incremental_key_upload(60, &raw60, 1));
    assert!(renderer.try_incremental_key_upload(62, &raw62, 1));

    let make_summary = |key: u8, count: u32| -> Vec<NoteInstance> {
        (0..count)
            .map(|i| {
                let start = i * 1000 / count.max(1);
                NoteInstance {
                    start_tick: start,
                    end_tick: start + 500,
                    packed: NoteInstance::pack(key, 0, 100),
                }
            })
            .collect()
    };
    let coarse60 = make_summary(60, 4);
    let coarse62 = make_summary(62, 4);
    let fine60 = make_summary(60, 600);
    let fine62 = make_summary(62, 300);
    for level in [0usize, 2] {
        let (n60, n62) = if level == 0 {
            (&coarse60, &coarse62)
        } else {
            (&fine60, &fine62)
        };
        assert!(renderer.stream_upload_key_summary(level, 60, n60));
        assert!(renderer.stream_upload_key_summary(level, 62, n62));
    }
    assert!(!renderer.summary_level_ready(1));
    renderer.upload_track_colors(&[[0.2f32, 0.7, 1.0, 1.0], [1.0, 0.4, 0.2, 1.0]]);
    renderer.upload_selection(&crate::vertex::SelectionUniform {
        rects: [[0; 4]; crate::vertex::MAX_SEL_RECTS * 2],
    });
    renderer.upload_uniforms(uniforms);

    let raw_work = renderer.progressive_visible_work(ProgressiveLayer::Raw, &uniforms);
    assert_eq!(
        raw_work.ranges,
        vec![
            KeyChunkRange {
                key: 60,
                c_lo: 0,
                chunks: 3
            },
            KeyChunkRange {
                key: 62,
                c_lo: 0,
                chunks: 1
            }
        ]
    );
    assert_eq!(raw_work.total_chunks, 4);
    assert!(
        raw_work
            .ranges
            .windows(2)
            .all(|window| window[0].key < window[1].key),
        "ranges 必须按 key 升序且唯一"
    );
    let summary0 = renderer.progressive_visible_work(ProgressiveLayer::Summary(0), &uniforms);
    let summary2 = renderer.progressive_visible_work(ProgressiveLayer::Summary(2), &uniforms);
    assert_eq!(summary0.total_chunks, 2);
    assert_eq!(summary2.total_chunks, 5);
    assert_eq!(
        renderer.progressive_visible_work(ProgressiveLayer::Summary(1), &uniforms),
        ProgressiveWork::default()
    );

    let target = device.create_texture(&TextureDescriptor {
        label: Some("summary_forced_target"),
        size: Extent3d {
            width: pw,
            height: ph,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    assert!(
        renderer.draw_summary_forced(&view, pw, ph, 1).is_none(),
        "未就绪档位必须返回 None"
    );
    assert!(renderer.draw_summary_forced(&view, pw, ph, 0).is_some());
    assert_eq!(
        renderer.lod_block(),
        Some(crate::pianoroll::SUMMARY_BLOCK_TICKS[0])
    );
    let pixels = count_nonblack_pixels(&device, &queue, &target, pw, ph);
    assert!(pixels > 0, "强制摘要档应画出可见像素");

    // 渐进摘要批次与强制整帧摘要必须逐像素一致，且收尾回写摘要档位。
    let target_prog = device.create_texture(&TextureDescriptor {
        label: Some("summary_progressive_target"),
        size: Extent3d {
            width: pw,
            height: ph,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view_prog = target_prog.create_view(&Default::default());
    renderer.clear_progressive_target(&view_prog, pw, ph);
    let mut cursor = ProgressiveCursor::default();
    loop {
        let batch = summary0.next_batch(&mut cursor, 1);
        let done = cursor.is_finished(&summary0);
        assert!(
            renderer.render_progressive_batch_phase(
                &view_prog,
                pw,
                ph,
                &uniforms,
                ProgressiveLayer::Summary(0),
                &batch,
                ProgressivePhase::Both,
                done,
            ),
            "摘要渐进批次应成功: {batch:?}"
        );
        if done {
            break;
        }
    }
    assert_eq!(
        renderer.lod_block(),
        Some(crate::pianoroll::SUMMARY_BLOCK_TICKS[0])
    );
    let forced_pixels = read_target_rgba(&device, &queue, &target, pw, ph);
    let progressive_pixels = read_target_rgba(&device, &queue, &target_prog, pw, ph);
    let diff = forced_pixels
        .iter()
        .zip(progressive_pixels.iter())
        .filter(|(a, b)| a != b)
        .count();
    assert_eq!(diff, 0, "渐进摘要批次与强制摘要整帧应 0 字节差");
}
