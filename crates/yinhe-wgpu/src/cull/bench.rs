//! 合成大规模音符基准：现状 GPU cull + 渲染路径（无 LOD）的每帧成本。
//!
//! 目的：拿到「可见音符数 → 帧时间」的真实曲线，判断 1 亿音符全曲视图
//! 离 60fps 有多远、瓶颈在 CPU 命令录制还是 GPU。
//!
//! 运行：
//!   cargo test -p yinhe-wgpu --release bench_synthetic_scale -- --ignored --nocapture
//!
//! 环境变量：
//!   YIN_BENCH_NOTES  总音符数（默认 100_000_000）
//!   YIN_BENCH_STEP   同一 key 内相邻音符 start_tick 间距（默认 64）
//!   YIN_BENCH_FRAMES 每个缩放档位的测量帧数（默认 3）
//!   YIN_BENCH_TRACKS 轨道数（默认 8）

use super::CullState;
use crate::vertex::{MAX_SEL_RECTS, NoteInstance, SelectionUniform, Uniforms};
use wgpu::*;
use yinhe_types::{KEY_COUNT, MAX_KEY};

/// 基准专用 device：关闭 `VALIDATION_INDIRECT_CALL`，与生产配置
/// （main.rs 的 instance flags）一致。默认 release 构建仍带此 flag，
/// wgpu-core 会对每条 indirect args 做 CPU 校验（multi_draw 时逐条
/// `DrawBatcher::add`），1 亿音符全曲视图下约 28ms/帧，掩盖真实成本。
fn bench_device() -> Option<(Device, Queue)> {
    let mut desc = InstanceDescriptor::new_without_display_handle();
    desc.flags = InstanceFlags::from_build_config()
        .with_env()
        .difference(InstanceFlags::VALIDATION_INDIRECT_CALL);
    let instance = Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    let caps = adapter.get_downlevel_capabilities();
    println!(
        "adapter: {:?} INDIRECT_EXECUTION={} MULTI_DRAW_INDIRECT_COUNT={}",
        adapter.get_info().backend,
        caps.flags.contains(DownlevelFlags::INDIRECT_EXECUTION),
        adapter
            .features()
            .contains(Features::MULTI_DRAW_INDIRECT_COUNT),
    );
    let desc = DeviceDescriptor {
        required_features: adapter.features() & Features::INDIRECT_FIRST_INSTANCE,
        ..Default::default()
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&desc)).ok()?;
    Some((device, queue))
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn upload_renderer_bulk_test(
    renderer: &mut crate::InstanceRenderer,
    notes: &[NoteInstance],
    offsets: &[u32; KEY_COUNT + 1],
    summaries: &[(Vec<NoteInstance>, [u32; KEY_COUNT + 1])],
) {
    for key in 0u8..=u8::MAX {
        let start = offsets[key as usize] as usize;
        let end = offsets[key as usize + 1] as usize;
        assert!(renderer.try_incremental_key_upload(key, &notes[start..end], 0));
    }
    for (level, (summary, summary_offsets)) in summaries.iter().enumerate() {
        for key in 0u8..=u8::MAX {
            let start = summary_offsets[key as usize] as usize;
            let end = summary_offsets[key as usize + 1] as usize;
            assert!(renderer.stream_upload_key_summary(level, key, &summary[start..end]));
        }
    }
}

/// 合成音符：每个 key 内按 start_tick 升序，start = i * step + key 偏移，
/// 长度 1 + i%8 tick，track 在 0..tracks 间轮转（模拟多轨密集黑乐谱）。
///
/// 只用 MIDI 的 128 个 key（shader 纵向硬编码 128 key），
/// 返回 `(notes, per_key_offsets, total_ticks)`。
fn synth_notes(n: usize, step: u32, tracks: u16) -> (Vec<NoteInstance>, [u32; KEY_COUNT + 1], u32) {
    use rayon::prelude::*;
    const MIDI_KEYS: usize = 128;
    let keys = MIDI_KEYS;
    let per_key = n / keys;
    let buckets: Vec<Vec<NoteInstance>> = (0..keys)
        .into_par_iter()
        .map(|k| {
            let mut v = Vec::with_capacity(per_key);
            // key 之间错开，避免所有 key 挤在同一 tick；key 内保持升序。
            let phase = k as u32 % step.max(1);
            for i in 0..per_key as u32 {
                let start = i * step + phase;
                v.push(NoteInstance {
                    start_tick: start,
                    end_tick: start + 1 + i % 8,
                    packed: NoteInstance::pack(k as u8, (i as u16) % tracks.max(1), 100),
                });
            }
            v
        })
        .collect();

    let mut offsets = [0u32; KEY_COUNT + 1];
    let mut all = Vec::with_capacity(per_key * keys);
    let mut total = 0u32;
    for (k, bucket) in buckets.into_iter().enumerate() {
        offsets[k] = total;
        total += bucket.len() as u32;
        all.extend(bucket);
    }
    // 128..KEY_COUNT 的 key 为空：offsets 尾部全部指向 total。
    for v in offsets.iter_mut().skip(keys) {
        *v = total;
    }
    let total_ticks = per_key as u32 * step;
    (all, offsets, total_ticks.max(1))
}

/// 读回各 key 的 draw args，累加 instance_count（可见实例总数）。
/// 只在测量帧之后调用；读回本身不计入帧时间。
fn count_visible_instances(device: &Device, queue: &Queue, cull: &CullState) -> u64 {
    let mut total_bytes = 0u64;
    for key in 0u8..=MAX_KEY {
        let cc = cull.raw().frame_chunks(key) as u64;
        if cc > 0 && cull.test_args_binding(key).is_some() {
            total_bytes += cc * 20;
        }
    }
    if total_bytes == 0 {
        return 0;
    }
    let readback = device.create_buffer(&BufferDescriptor {
        label: Some("bench_args_readback"),
        size: total_bytes,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    let mut offset = 0u64;
    for key in 0u8..=MAX_KEY {
        let cc = cull.raw().frame_chunks(key) as u64;
        if cc == 0 {
            continue;
        }
        let Some((src, src_offset, _)) = cull.test_args_binding(key) else {
            continue;
        };
        enc.copy_buffer_to_buffer(src, src_offset, &readback, offset, cc * 20);
        offset += cc * 20;
    }
    queue.submit([enc.finish()]);
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done2 = done.clone();
    readback.slice(..).map_async(MapMode::Read, move |_| {
        done2.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    if device.poll(PollType::wait_indefinitely()).is_err() {
        return 0;
    }
    if !done.load(std::sync::atomic::Ordering::SeqCst) {
        return 0;
    }
    let Ok(view) = readback.slice(..).get_mapped_range() else {
        return 0;
    };
    let mut visible = 0u64;
    for chunk in view.as_chunks::<20>().0 {
        visible += u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]) as u64;
    }
    drop(view);
    readback.unmap();
    visible
}

/// args 数量 → CPU 提交成本曲线（A 大 chunk / B 紧凑输出的收益来源）。
/// 每条 args 的 instance_count=0，GPU 不执行绘制，只测命令编码成本。
fn bench_args_scaling(
    device: &Device,
    queue: &Queue,
    renderer: &crate::InstanceRenderer,
    target_view: &TextureView,
    pw: u32,
    ph: u32,
) {
    let max_args = 390_625u32; // 1e8 / 256
    let mut args_data = vec![0u32; max_args as usize * 5];
    for chunk in args_data.as_chunks_mut::<5>().0 {
        chunk[0] = 6; // index_count；instance_count = 0
    }
    let args_buf = device.create_buffer(&BufferDescriptor {
        label: Some("bench_fake_args"),
        size: max_args as u64 * 20,
        usage: BufferUsages::INDIRECT | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&args_buf, 0, bytemuck::cast_slice(&args_data));

    let rs = renderer.render_state();
    let (vis_buf, vis_offset, vis_size) = renderer
        .cull
        .test_visible_binding(0)
        .expect("key0 visible workspace slice");
    let bg = renderer.cull.raw().all_bind_group(0).expect("key0 bg");

    let depth = device.create_texture(&TextureDescriptor {
        label: Some("bench_depth"),
        size: Extent3d {
            width: pw.max(1),
            height: ph.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: crate::pipeline::PR_DEPTH_FORMAT,
        usage: TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let depth_view = depth.create_view(&TextureViewDescriptor::default());
    println!("\nargs 数量 → CPU 提交成本（multi_draw，instance_count=0）");
    for &n in &[390_625u32, 24_414, 12_207, 3_052, 765, 128] {
        let mut min_cpu = f64::MAX;
        for _ in 0..3 {
            let t = std::time::Instant::now();
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut pass = crate::util::begin_pianoroll_pass(
                    &mut enc,
                    target_view,
                    Some(&depth_view),
                    &rs.pipeline,
                    &rs.bind_group,
                    pw,
                    ph,
                );
                pass.set_pipeline(&rs.note_pipeline);
                pass.set_bind_group(0, &rs.bind_group, &[]);
                pass.set_index_buffer(rs.index_buffer.slice(..), IndexFormat::Uint32);
                pass.set_bind_group(1, bg, &[]);
                pass.set_vertex_buffer(0, vis_buf.slice(vis_offset..vis_offset + vis_size));
                pass.multi_draw_indexed_indirect(&args_buf, 0, n);
            }
            queue.submit([enc.finish()]);
            min_cpu = min_cpu.min(t.elapsed().as_secs_f64() * 1e3);
        }
        println!("{n:>8} args: CPU {min_cpu:.2}ms");
    }
    device
        .poll(PollType::wait_indefinitely())
        .expect("poll failed");
}

#[test]
#[ignore]
fn bench_synthetic_scale() {
    let n = env_usize("YIN_BENCH_NOTES", 100_000_000);
    let step = env_usize("YIN_BENCH_STEP", 64) as u32;
    let frames = env_usize("YIN_BENCH_FRAMES", 3).max(2);
    let tracks = env_usize("YIN_BENCH_TRACKS", 8) as u16;

    println!("== 合成规模基准（现状：无 LOD） ==");
    println!("目标音符 {n}，step {step} tick，tracks {tracks}，每档 {frames} 帧");

    let t = std::time::Instant::now();
    let (all, offsets, total_ticks) = synth_notes(n, step, tracks);
    println!(
        "合成 {} 音符（{:.0}MB CPU）: {:.0}ms，时间轴 {total_ticks} ticks",
        all.len(),
        all.len() as f64 * 12.0 / 1e6,
        t.elapsed().as_secs_f64() * 1e3
    );

    let Some((device, queue)) = bench_device() else {
        eprintln!("无可用 GPU 适配器，跳过");
        return;
    };

    // ── LOD 摘要层（生产函数）的段数与构建成本 ──
    let t = std::time::Instant::now();
    let summaries = crate::pianoroll::build_summaries(&all, &offsets);
    println!(
        "摘要构建合计 {:.0}ms（生产路径，加载时一次）",
        t.elapsed().as_secs_f64() * 1e3
    );
    for (i, (s, _)) in summaries.iter().enumerate() {
        println!(
            "摘要 block={:>6}: {:>9} 段 {:>7.1}MB",
            crate::pianoroll::SUMMARY_BLOCK_TICKS[i],
            s.len(),
            s.len() as f64 * 12.0 / 1e6
        );
    }

    let format = TextureFormat::Rgba8UnormSrgb;
    let mut renderer = crate::InstanceRenderer::new(device.clone(), queue.clone(), format);

    let t = std::time::Instant::now();
    upload_renderer_bulk_test(&mut renderer, &all, &offsets, &summaries);
    println!(
        "全量上传（音符 + 摘要）: {:.0}ms, cull_ready={}",
        t.elapsed().as_secs_f64() * 1e3,
        renderer.cull_ready()
    );
    assert!(renderer.cull_ready(), "cull 未就绪（显存预算失败？）");
    drop(all);

    let colors: Vec<[f32; 4]> = (0..tracks.max(1))
        .map(|i| {
            let f = i as f32 / tracks.max(1) as f32;
            [0.2 + 0.6 * f, 0.5, 1.0 - 0.5 * f, 1.0]
        })
        .collect();
    renderer.upload_track_colors(&colors);
    renderer.upload_selection(&SelectionUniform {
        rects: [[0; 4]; MAX_SEL_RECTS * 2],
    });

    // 清空队列（write_buffer 的拷贝在 submit 时才发生），并测空 submit+poll 开销。
    queue.submit([device.create_command_encoder(&Default::default()).finish()]);
    device
        .poll(PollType::wait_indefinitely())
        .expect("poll failed");
    let mut empty_poll_ms = f64::MAX;
    for _ in 0..5 {
        let t = std::time::Instant::now();
        queue.submit([device.create_command_encoder(&Default::default()).finish()]);
        device
            .poll(PollType::wait_indefinitely())
            .expect("poll failed");
        empty_poll_ms = empty_poll_ms.min(t.elapsed().as_secs_f64() * 1e3);
    }
    println!("空 submit+poll 固定开销: {empty_poll_ms:.3}ms");

    let (pw, ph) = (1600u32, 900u32);
    let target = device.create_texture(&TextureDescriptor {
        label: Some("bench_target"),
        size: Extent3d {
            width: pw,
            height: ph,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());

    let kb_w = 80.0f32;
    // 只考虑 MIDI 的 128 key；key_height=7 让 128 个 key 全部落在 900px
    // 视口内，测量最坏的「全 key + 全曲」可见情况。
    let kh = 7.0f32;
    let main_w = pw as f32 - kb_w;

    // 屏上可见 tick 数逐档 ×8：从全曲到放大到 1 tick ≈ 1px 以上。
    let divisors = [1u32, 8, 64, 512, 4096, 32768, 131072];
    println!(
        "\n{:>11} {:>11} {:>11} {:>6} {:>9} {:>9} {:>9} {:>9}",
        "屏上tick", "ppu", "实例/段", "层", "CPU/ms", "GPU/ms", "帧/ms", "FPS"
    );
    for &div in &divisors {
        let tos = (total_ticks / div).max(64);
        // 真实 app 的 view 缩放下限为 PIXELS_PER_TICK_MIN（view_base.rs），基准同样 clamp，
        // 否则会测出真实不可达的 ppu（大档位被删后那种档宽会严重亚像素）。
        let ppu = (f64::from(main_w) / tos as f64).max(yinhe_types::PIXELS_PER_TICK_MIN);
        let scroll_x = ((total_ticks as f64 * ppu - f64::from(main_w)) / 2.0).max(0.0);

        let mut min_cpu = f64::MAX;
        let mut min_gpu = f64::MAX;
        for f in 0..frames {
            let u = Uniforms {
                width: pw as f32,
                height: ph as f32,
                scroll_x: scroll_x as f32 + f as f32,
                scroll_y: 0.0,
                pixels_per_tick: ppu as f32,
                key_height: kh,
                keyboard_width: kb_w,
                mode: 1,
                track_count: tracks as u32,
                ..Default::default()
            };
            renderer.upload_uniforms(u);
            let t = std::time::Instant::now();
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.draw(&mut enc, &target_view, pw, ph);
            queue.submit([enc.finish()]);
            let cpu_ms = t.elapsed().as_secs_f64() * 1e3;
            let t = std::time::Instant::now();
            device
                .poll(PollType::wait_indefinitely())
                .expect("poll failed");
            let gpu_ms = (t.elapsed().as_secs_f64() * 1e3 - empty_poll_ms).max(0.0);
            if f > 0 {
                min_cpu = min_cpu.min(cpu_ms);
                min_gpu = min_gpu.min(gpu_ms);
            }
        }
        // 摘要层生效时，原始层 args 不含本帧内容；直接显示摘要段数。
        let active_level = crate::pianoroll::select_summary_level(ppu as f32).and_then(|best| {
            (best..crate::pianoroll::SUMMARY_BLOCK_TICKS.len())
                .find(|&level| renderer.cull.summary_level_ready(level))
        });
        let visible = match active_level {
            Some(level) => renderer.cull.summary_levels()[level].instance_count(),
            None => count_visible_instances(&device, &queue, &renderer.cull),
        };
        let summary_tag = match active_level {
            Some(level) => format!("L{level}段"),
            None => String::new(),
        };
        let frame_ms = min_cpu.max(min_gpu);
        println!(
            "{:>11} {:>11.5} {:>11} {:>6} {:>9.2} {:>9.2} {:>9.2} {:>9.1}",
            tos,
            ppu,
            visible,
            summary_tag,
            min_cpu,
            min_gpu,
            frame_ms,
            1000.0 / frame_ms.max(0.001)
        );
    }

    // ── 诊断：全曲视图但只显示 1 个 key（绘制量≈0，buffer 规模不变）──
    // 区分 CPU 帧时间是与「绘制规模」相关还是与「buffer 总规模 / 提交」相关。
    {
        let u = Uniforms {
            width: pw as f32,
            height: ph as f32,
            scroll_x: 0.0,
            scroll_y: 0.0,
            pixels_per_tick: (f64::from(main_w) / total_ticks as f64)
                .max(yinhe_types::PIXELS_PER_TICK_MIN) as f32,
            key_height: 1000.0, // 纵向只覆盖 1 个 key
            keyboard_width: kb_w,
            mode: 1,
            track_count: tracks as u32,
            ..Default::default()
        };
        renderer.upload_uniforms(u);
        let mut min_cpu = f64::MAX;
        for f in 0..frames.max(2) {
            let mut u2 = u;
            u2.scroll_x = f as f32;
            renderer.upload_uniforms(u2);
            let t = std::time::Instant::now();
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.draw(&mut enc, &target_view, pw, ph);
            queue.submit([enc.finish()]);
            let cpu_ms = t.elapsed().as_secs_f64() * 1e3;
            device
                .poll(PollType::wait_indefinitely())
                .expect("poll failed");
            if f > 0 {
                min_cpu = min_cpu.min(cpu_ms);
            }
        }
        let visible = count_visible_instances(&device, &queue, &renderer.cull);
        println!("诊断（全曲视图 / 1 key，可见 {visible}）: CPU {min_cpu:.2}ms");
    }

    // 静止帧（uniforms 不变 → cull dispatch skip）：测量纯 draw 录制 + 上帧 args 的绘制。
    let u = Uniforms {
        width: pw as f32,
        height: ph as f32,
        scroll_x: 0.0,
        scroll_y: 0.0,
        pixels_per_tick: main_w / total_ticks as f32,
        key_height: kh,
        keyboard_width: kb_w,
        mode: 1,
        track_count: tracks as u32,
        ..Default::default()
    };
    renderer.upload_uniforms(u);
    let mut enc = device.create_command_encoder(&Default::default());
    renderer.draw(&mut enc, &target_view, pw, ph);
    queue.submit([enc.finish()]);
    device
        .poll(PollType::wait_indefinitely())
        .expect("poll failed");
    let t = std::time::Instant::now();
    let mut enc = device.create_command_encoder(&Default::default());
    renderer.draw(&mut enc, &target_view, pw, ph);
    queue.submit([enc.finish()]);
    let idle_cpu = t.elapsed().as_secs_f64() * 1e3;
    let t = std::time::Instant::now();
    device
        .poll(PollType::wait_indefinitely())
        .expect("poll failed");
    let idle_gpu = (t.elapsed().as_secs_f64() * 1e3 - empty_poll_ms).max(0.0);
    println!("\n静止帧（全曲视图，cull skip）: CPU {idle_cpu:.2}ms, GPU {idle_gpu:.2}ms");

    // ── A/B 方案：args 数量 → CPU 提交成本（大 chunk / 紧凑输出）──
    bench_args_scaling(&device, &queue, &renderer, &target_view, pw, ph);
}

/// 真实 MIDI 端到端基准：解析 → 构建音符 + 摘要 → 上传 → 多缩放档位
/// 实测 CPU/GPU 帧时间。用生产渲染路径（含 LOD 摘要层自动选档）。
///
/// 运行：
///   YIN_BENCH_MIDI=/path/to.mid cargo test -p yinhe-wgpu --release \
///     bench_real_midi -- --ignored --nocapture
#[test]
#[ignore]
fn bench_real_midi() {
    let path = std::env::var("YIN_BENCH_MIDI")
        .unwrap_or_else(|_| "/Users/jieneng/Music/MIDIs/ReptilianDarkRitual.mid".into());
    let t = std::time::Instant::now();
    let model = yinhe_midi::parse_path(&path).expect("解析 MIDI 失败");
    println!(
        "解析: {:.0}ms, {} 音符, 总长 {} tick, {} 轨道",
        t.elapsed().as_secs_f64() * 1e3,
        model.note_count,
        model.tick_length,
        model.tracks.len()
    );

    let hidden = std::collections::HashSet::new();
    let track_visible: Vec<bool> = vec![true; model.tracks.len()];
    let t = std::time::Instant::now();
    let (all, offsets) = crate::pianoroll::build_all_notes(&model, &hidden, &track_visible);
    println!(
        "build_all_notes: {:.0}ms, {} 音符 ({:.0}MB)",
        t.elapsed().as_secs_f64() * 1e3,
        all.len(),
        all.len() as f64 * 12.0 / 1e6
    );

    let t = std::time::Instant::now();
    let summaries = crate::pianoroll::build_summaries(&all, &offsets);
    println!(
        "摘要构建合计 {:.0}ms（档内并行，生产路径，加载时一次）",
        t.elapsed().as_secs_f64() * 1e3
    );
    for (i, (s, _)) in summaries.iter().enumerate() {
        let tag = if s.is_empty() {
            "（空/超上限跳过）"
        } else {
            ""
        };
        println!(
            "摘要 block={:>6}: {:>9} 段 {:>7.1}MB{}",
            crate::pianoroll::SUMMARY_BLOCK_TICKS[i],
            s.len(),
            s.len() as f64 * 12.0 / 1e6,
            tag
        );
    }

    let Some((device, queue)) = bench_device() else {
        eprintln!("无可用 GPU 适配器，跳过");
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let mut renderer = crate::InstanceRenderer::new(device.clone(), queue.clone(), format);
    let t = std::time::Instant::now();
    upload_renderer_bulk_test(&mut renderer, &all, &offsets, &summaries);
    println!(
        "全量上传（音符 + 摘要）: {:.0}ms, cull_ready={}",
        t.elapsed().as_secs_f64() * 1e3,
        renderer.cull_ready()
    );
    drop(all);

    let colors: Vec<[f32; 4]> = (0..model.tracks.len().max(1))
        .map(|i| {
            let f = (i % 16) as f32 / 16.0;
            [0.2 + 0.6 * f, 0.5, 1.0 - 0.5 * f, 1.0]
        })
        .collect();
    renderer.upload_track_colors(&colors);
    renderer.upload_selection(&SelectionUniform {
        rects: [[0; 4]; MAX_SEL_RECTS * 2],
    });

    queue.submit([device.create_command_encoder(&Default::default()).finish()]);
    device
        .poll(PollType::wait_indefinitely())
        .expect("poll failed");
    let mut empty_poll_ms = f64::MAX;
    for _ in 0..5 {
        let t = std::time::Instant::now();
        queue.submit([device.create_command_encoder(&Default::default()).finish()]);
        device
            .poll(PollType::wait_indefinitely())
            .expect("poll failed");
        empty_poll_ms = empty_poll_ms.min(t.elapsed().as_secs_f64() * 1e3);
    }

    let (pw, ph) = (1520u32, 900u32);
    let target = device.create_texture(&TextureDescriptor {
        label: Some("real_midi_target"),
        size: Extent3d {
            width: pw,
            height: ph,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());

    let kb_w = 80.0f32;
    let kh = 7.0f32;
    let main_w = pw as f32 - kb_w;
    let total_ticks = model.tick_length.max(1);
    let frames = env_usize("YIN_BENCH_FRAMES", 3).max(2);
    println!(
        "\n{:>11} {:>11} {:>11} {:>6} {:>9} {:>9} {:>9} {:>9}",
        "屏上tick", "ppu", "实例/段", "层", "CPU/ms", "GPU/ms", "帧/ms", "FPS"
    );
    // 固定缩放对比稀疏、邻近密集段、密集段。秒数表示视口左沿。
    let starts = std::env::var("YIN_BENCH_STARTS").ok();
    let cases: Vec<_> = match starts.as_deref() {
        Some(list) => list
            .split(',')
            .map(|s| {
                let sec = s.trim().parse::<f64>().expect("起点应为秒数");
                assert!(sec.is_finite() && sec >= 0.);
                (Some(sec), env_usize("YIN_BENCH_TICKS", 2304).max(1) as u64)
            })
            .collect(),
        None => [1u64, 4, 16, 32, 64, 128, 192, 256, 1024, 4096, 16384]
            .into_iter()
            .map(|div| (None, (total_ticks / div).max(64)))
            .collect(),
    };
    for (start, tos) in cases {
        // 真实 app 的 view 缩放下限为 PIXELS_PER_TICK_MIN（view_base.rs），基准同样 clamp，
        // 否则会测出真实不可达的 ppu（大档位被删后那种档宽会严重亚像素）。
        let ppu = (f64::from(main_w) / tos as f64).max(yinhe_types::PIXELS_PER_TICK_MIN);
        let scroll_x = match start {
            Some(sec) => model.tempo_map.tick_at_time(sec) * ppu,
            None => ((total_ticks as f64 * ppu - f64::from(main_w)) / 2.0).max(0.0),
        };
        let mut elapsed = Vec::with_capacity(frames);
        let mut min_cpu = f64::MAX;
        let mut min_gpu = f64::MAX;
        for f in 0..frames {
            let u = Uniforms {
                width: pw as f32,
                height: ph as f32,
                scroll_x: scroll_x as f32 + f as f32,
                scroll_y: 0.0,
                pixels_per_tick: ppu as f32,
                key_height: kh,
                keyboard_width: kb_w,
                mode: 1,
                track_count: colors.len() as u32,
                ..Default::default()
            };
            renderer.upload_uniforms(u);
            let t = std::time::Instant::now();
            let mut enc = device.create_command_encoder(&Default::default());
            renderer.draw(&mut enc, &target_view, pw, ph);
            queue.submit([enc.finish()]);
            let cpu_ms = t.elapsed().as_secs_f64() * 1e3;
            let t = std::time::Instant::now();
            device
                .poll(PollType::wait_indefinitely())
                .expect("poll failed");
            let gpu_ms = (t.elapsed().as_secs_f64() * 1e3 - empty_poll_ms).max(0.0);
            elapsed.push(cpu_ms + gpu_ms);
            if f > 0 {
                min_cpu = min_cpu.min(cpu_ms);
                min_gpu = min_gpu.min(gpu_ms);
            }
        }
        if let Some(sec) = start {
            let first = elapsed.remove(0);
            elapsed.sort_by(f64::total_cmp);
            println!(
                "起点 {sec}s 提交及等待/ms 首帧 {first:.2} 后续中位 {:.2} 最慢 {:.2}",
                elapsed[elapsed.len() / 2],
                elapsed[elapsed.len() - 1]
            );
        }
        let active_level = crate::pianoroll::select_summary_level(ppu as f32).and_then(|best| {
            (best..crate::pianoroll::SUMMARY_BLOCK_TICKS.len())
                .find(|&level| renderer.cull.summary_level_ready(level))
        });
        let (visible, tag) = match active_level {
            Some(level) => (
                renderer.cull.summary_levels()[level].instance_count(),
                format!("L{level}"),
            ),
            None => (
                count_visible_instances(&device, &queue, &renderer.cull),
                String::new(),
            ),
        };
        let frame_ms = min_cpu.max(min_gpu);
        println!(
            "{:>11} {:>11.5} {:>11} {:>6} {:>9.2} {:>9.2} {:>9.2} {:>9.1}",
            tos,
            ppu,
            visible,
            tag,
            min_cpu,
            min_gpu,
            frame_ms,
            1000.0 / frame_ms.max(0.001)
        );
    }

    // ── AM 力度条 LOD：摘要构建 + 各缩放档位的切片构建成本 ──
    use yinhe_types::{AutomationPanelView, TimelineViewBase};
    let track_visible_all = vec![true; model.tracks.len()];
    let t = std::time::Instant::now();
    let vsum = std::sync::Arc::new(crate::automation::VelocitySummary::build(
        &model,
        &track_visible_all,
    ));
    println!(
        "\n力度条摘要构建（全量音符）: {:.0}ms",
        t.elapsed().as_secs_f64() * 1e3
    );
    println!(
        "{:>11} {:>11} {:>11} {:>6} {:>10}",
        "屏上tick", "ppu", "bars", "档", "构建/ms"
    );
    for &div in &[1u32, 4, 16, 32, 64, 256, 1024] {
        let tos = (total_ticks / u64::from(div)).max(64);
        // 真实 app 的 view 缩放下限为 PIXELS_PER_TICK_MIN（view_base.rs），基准同样 clamp，
        // 否则会测出真实不可达的 ppu（大档位被删后那种档宽会严重亚像素）。
        let ppu = (f64::from(main_w) / tos as f64).max(yinhe_types::PIXELS_PER_TICK_MIN);
        let scroll_x = ((total_ticks as f64 * ppu - f64::from(main_w)) / 2.0).max(0.0);
        let view = AutomationPanelView {
            base: TimelineViewBase {
                pixels_per_tick: ppu,
                scroll_x,
                scroll_y: 0.0,
                left_panel_width: kb_w,
                dirty: true,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            ..Default::default()
        };
        let level = vsum.level_for_ppu(ppu as f32);
        let mut bars = Vec::new();
        let mut min_ms = f64::MAX;
        for _ in 0..3 {
            bars.clear();
            let t = std::time::Instant::now();
            let window = crate::automation::VelocitySummary::view_window(
                ppu as f32,
                0,
                total_ticks.min(u64::from(u32::MAX)) as u32,
            );
            let snapshot = window.map(|window| {
                crate::automation::VelocitySnapshot::from_arc(0, window, vsum.clone())
            });
            let source = match (level, snapshot.as_ref()) {
                (Some(level), Some(snapshot)) => {
                    crate::automation::velocity_bars::VelocityDrawSource::Summary {
                        snapshot,
                        level,
                    }
                }
                _ => crate::automation::velocity_bars::VelocityDrawSource::Raw,
            };
            crate::automation::velocity_bars::build_velocity_bars(
                &mut bars,
                main_w,
                &model,
                &view,
                &track_visible_all,
                &std::collections::HashSet::new(),
                source,
            );
            min_ms = min_ms.min(t.elapsed().as_secs_f64() * 1e3);
        }
        println!(
            "{:>11} {:>11.5} {:>11} {:>6} {:>10.2}",
            tos,
            ppu,
            bars.len(),
            level.map(|l| format!("L{l}")).unwrap_or_default(),
            min_ms
        );
    }
}
