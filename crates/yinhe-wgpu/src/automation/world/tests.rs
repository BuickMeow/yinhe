use super::*;
use crate::vertex::CurveInstance;
use std::time::Instant;
use yinhe_types::{
    AnchorSelection, AutomationEvent, AutomationLane, AutomationTarget, SegmentShape,
};

fn lane_with_events(track: u16, ticks: &[u32], value: impl Fn(usize) -> f32) -> AutomationLane {
    AutomationLane {
        target: AutomationTarget::CC { controller: 7 },
        track,
        events: ticks
            .iter()
            .enumerate()
            .map(|(i, &tick)| AutomationEvent {
                id: i as u32 + 1,
                tick,
                value: value(i),
                shape: SegmentShape::Step,
            })
            .collect(),
    }
}

#[test]
fn window_plan_contains_visible_with_prefetch_and_is_stable_inside_page() {
    let w = AutomationCurveWindow::plan(100_000, 126_000, 0.05);
    assert!(w.covers(100_000, 126_000));
    assert!(w.tick_lo <= 100_000 && w.tick_hi >= 126_000);
    // 同一分页窗口内的平移不改变窗口（否则会逐帧重建）。
    let safe_lo = w.tick_lo.min(100_000) + 1;
    let w2 = AutomationCurveWindow::plan(safe_lo, safe_lo + 26_000, 0.05);
    if w2 == w {
        assert!(w2.covers(safe_lo, safe_lo + 26_000));
    }
    // 至少预留 2 页向前空间。
    let tile = u64::from(w.tile_ticks);
    assert!(u64::from(w.tick_hi) >= 126_000u64 + tile);
}

#[test]
fn window_plan_handles_timeline_end_without_wrap() {
    // 工程接近 u32::MAX 时，分页窗口不得回绕到 0。
    for ppu in [0.05f32, 1.0, 300.0] {
        let lo = u32::MAX - 500;
        let hi = u32::MAX - 100;
        let w = AutomationCurveWindow::plan(lo, hi, ppu);
        assert!(w.tick_lo <= lo, "ppu={ppu} window={w:?}");
        assert!(w.tick_hi >= hi, "ppu={ppu} window={w:?}");
        assert!(w.tick_hi > w.tick_lo, "ppu={ppu} window={w:?}");
        assert!(w.covers(lo, hi), "ppu={ppu} window={w:?}");
        let end = AutomationCurveWindow::plan(u32::MAX, u32::MAX, ppu);
        assert!(end.tick_lo < end.tick_hi, "ppu={ppu} end={end:?}");
    }
}

#[test]
fn relative_tick_keeps_subtick_curve_precision_near_u32_max() {
    let base = u32::MAX - 4096;
    let lane = AutomationLane {
        target: AutomationTarget::CC { controller: 7 },
        track: 0,
        events: vec![
            AutomationEvent {
                id: 1,
                tick: base + 100,
                value: 0.0,
                shape: SegmentShape::from_css_bezier(0.25, 0.1, 0.25, 1.0),
            },
            AutomationEvent {
                id: 2,
                tick: base + 148,
                value: 1.0,
                shape: SegmentShape::Step,
            },
        ],
    };
    let window = AutomationCurveWindow {
        tick_lo: base,
        tick_hi: base + 2048,
        lod_block: 0,
        tile_ticks: 256,
    };
    let input = AutomationInputForTest { lane, window }.build();
    let snap = build_snapshot(9, &input);
    let curves: Vec<&CurveInstance> = snap
        .instances
        .iter()
        .filter(|inst| {
            if inst.shape & CurveInstance::WORLD_BIT == 0 || inst.shape & 0xFF != 0 {
                return false;
            }
            let lo = inst.x1.min(inst.x2);
            let hi = inst.x1.max(inst.x2);
            // 只取贝塞尔段 [100, 148] 内的采样子段，排除窗口起点的 chase 段。
            lo >= 99.999 && hi <= 148.001 && hi > lo
        })
        .collect();
    assert!(!curves.is_empty());
    let min_x = curves
        .iter()
        .map(|c| c.x1.min(c.x2))
        .fold(f32::INFINITY, f32::min);
    let max_x = curves
        .iter()
        .map(|c| c.x1.max(c.x2))
        .fold(f32::NEG_INFINITY, f32::max);
    assert!((min_x - 100.0).abs() < 1e-3, "曲线起点失真：{min_x}");
    assert!((max_x - 148.0).abs() < 1e-3, "曲线终点失真：{max_x}");
    // 贝塞尔采样点应保留亚 tick 小数（不能因高 tick 基数被量化成整数）。
    assert!(
        curves
            .iter()
            .any(|c| c.x1.fract().abs() > 1e-4 || c.x2.fract().abs() > 1e-4),
        "高 tick 下亚 tick 采样点被抹平（x 范围 {min_x}..{max_x}）"
    );
}

struct AutomationInputForTest {
    lane: AutomationLane,
    window: AutomationCurveWindow,
}

impl AutomationInputForTest {
    fn build(&self) -> AutomationCurveInput {
        AutomationCurveInput {
            window: self.window,
            anchor_scale: crate::automation::ANCHOR_SCALE_DESKTOP,
            dark_mode: true,
            lanes: vec![AutomationCurveLaneInput::collect(
                &self.lane,
                self.window,
                1.0,
                0.0,
                80.0,
                &[[1.0; 4]],
                true,
                false,
                &[],
                AnchorSelection::None,
            )],
        }
    }
}

#[test]
fn lod_buckets_keep_envelope_and_base_union_for_folded() {
    let lane = lane_with_events(0, &[100, 105, 110, 115], |i| [0.2, 0.9, 0.1, 0.5][i]);
    let colors = [[0.8, 0.4, 0.2, 1.0]];
    let window = AutomationCurveWindow {
        tick_lo: 64,
        tick_hi: 256,
        lod_block: 64,
        tile_ticks: 2048,
    };
    let colors_vec = colors;
    let normal = AutomationCurveLaneInput::collect(
        &lane,
        window,
        1.0,
        0.0,
        100.0,
        &colors_vec,
        false,
        false,
        &[],
        AnchorSelection::None,
    );
    let folded = AutomationCurveLaneInput::collect(
        &lane,
        window,
        1.0,
        0.0,
        100.0,
        &colors_vec,
        false,
        true,
        &[],
        AnchorSelection::None,
    );
    let input = AutomationCurveInput {
        window,
        anchor_scale: 0.5,
        dark_mode: true,
        lanes: vec![normal, folded],
    };
    let snap = build_snapshot(7, &input);
    assert!(!snap.instances.is_empty());
    assert_eq!(snap.overlay.len(), 1, "单桶折叠竖线合并为一条并集竖线");
    // 折叠并集从基线 0 到最大 0.9。
    let stem = snap.overlay[0];
    assert_eq!(stem.shape & 0xFF, 0);
    assert!((stem.y1 - 0.0).abs() < 1e-6);
    assert!((stem.y2 - 0.9).abs() < 1e-6);
}

#[test]
fn collect_includes_boundary_events_for_curve_continuity() {
    let lane = lane_with_events(0, &[10, 100, 500, 900], |i| i as f32 * 0.25);
    let window = AutomationCurveWindow {
        tick_lo: 200,
        tick_hi: 600,
        lod_block: 0,
        tile_ticks: 4096,
    };
    let input = AutomationCurveLaneInput::collect(
        &lane,
        window,
        1.0,
        0.0,
        80.0,
        &[[1.0; 4]],
        false,
        false,
        &[],
        AnchorSelection::None,
    );
    let ticks: Vec<u32> = input.events.iter().map(|e| e.tick).collect();
    assert_eq!(ticks, vec![100, 500, 900], "窗口前后各带一个边界事件");
    let snap = build_snapshot(
        1,
        &AutomationCurveInput {
            window,
            anchor_scale: 0.5,
            dark_mode: true,
            lanes: vec![input],
        },
    );
    // 事件 100→500 的 Step 横线 + 竖跳，500→900 横线（被窗口裁剪）。
    assert!(snap.instances.len() >= 2);
}

#[test]
fn lod_sparse_single_event_buckets_match_raw_exactly() {
    let lane = AutomationLane {
        target: AutomationTarget::CC { controller: 7 },
        track: 0,
        events: vec![
            AutomationEvent {
                id: 1,
                tick: 100,
                value: 0.2,
                shape: SegmentShape::Step,
            },
            AutomationEvent {
                id: 2,
                tick: 220,
                value: 0.8,
                shape: SegmentShape::Step,
            },
            AutomationEvent {
                id: 3,
                tick: 360,
                value: 0.35,
                shape: SegmentShape::linear_curve(),
            },
            AutomationEvent {
                id: 4,
                tick: 520,
                value: 0.9,
                shape: SegmentShape::from_css_bezier(0.17, 0.67, 0.83, 0.67),
            },
            AutomationEvent {
                id: 5,
                tick: 700,
                value: 0.4,
                shape: SegmentShape::Step,
            },
        ],
    };
    let colors = [[0.8, 0.4, 0.2, 1.0]];
    let make_input = |lod_block: u32| AutomationCurveInput {
        window: AutomationCurveWindow {
            tick_lo: 0,
            tick_hi: 1024,
            lod_block,
            tile_ticks: 4096,
        },
        anchor_scale: crate::automation::ANCHOR_SCALE_DESKTOP,
        dark_mode: true,
        lanes: vec![AutomationCurveLaneInput::collect(
            &lane,
            AutomationCurveWindow {
                tick_lo: 0,
                tick_hi: 1024,
                lod_block,
                tile_ticks: 4096,
            },
            1.0,
            4.0,
            80.0,
            &colors,
            true,
            false,
            &[],
            AnchorSelection::None,
        )],
    };
    // 每桶最多 1 个事件时，LOD 必须与 raw 生成完全相同实例（形状/控制点/锚点）。
    let raw = build_snapshot(1, &make_input(0));
    let lod = build_snapshot(1, &make_input(64));
    assert!(!raw.instances.is_empty());
    assert_eq!(
        bytemuck::cast_slice::<CurveInstance, u8>(&raw.instances),
        bytemuck::cast_slice::<CurveInstance, u8>(&lod.instances),
        "稀疏事件 LOD 不应改变 Step/线性/贝塞尔几何"
    );
}

#[test]
fn lod_dense_buckets_compact_and_selected_anchor_stays_exact() {
    let mut events = Vec::new();
    for i in 0..256u32 {
        // 每 tick 多个事件，覆盖同 tick 多值跳变，全部落在同一 LOD 桶内。
        for (j, value) in [0.1f32, 0.9, 0.4].into_iter().enumerate() {
            events.push(AutomationEvent {
                id: i * 3 + j as u32 + 1,
                tick: 1000 + i,
                value: value + f32::from(i as u16 % 7) * 0.01,
                shape: if j == 2 {
                    SegmentShape::linear_curve()
                } else {
                    SegmentShape::Step
                },
            });
        }
    }
    // 选中一个非极值中间事件，验证 LOD 仍给出精确锚点位置。
    let selected_tick = events[100].tick;
    let selected_value = events[100].value;
    let lane = AutomationLane {
        target: AutomationTarget::CC { controller: 7 },
        track: 0,
        events,
    };
    let colors = [[0.8, 0.4, 0.2, 1.0]];
    let window = AutomationCurveWindow {
        tick_lo: 1000,
        tick_hi: 1300,
        lod_block: 64,
        tile_ticks: 4096,
    };
    let input = AutomationCurveInput {
        window,
        anchor_scale: crate::automation::ANCHOR_SCALE_DESKTOP,
        dark_mode: true,
        lanes: vec![AutomationCurveLaneInput::collect(
            &lane,
            window,
            1.0,
            0.0,
            80.0,
            &colors,
            true,
            false,
            &[],
            AnchorSelection::Rects(&[yinhe_types::AnchorSelRect {
                tick_start: f64::from(selected_tick),
                tick_end: f64::from(selected_tick),
                value_range: Some((selected_value, selected_value)),
                include_tick_end: true,
            }]),
        )],
    };
    let snap = build_snapshot(3, &input);
    let raw_window = AutomationCurveWindow {
        lod_block: 0,
        ..window
    };
    let raw_input = AutomationCurveInput {
        window: raw_window,
        ..input.clone()
    };
    let raw = build_snapshot(3, &raw_input);
    assert!(
        snap.instances.len() * 4 < raw.instances.len(),
        "密集桶应显著压缩实例：lod={} raw={}",
        snap.instances.len(),
        raw.instances.len()
    );
    let last = *snap.instances.last().expect("selected anchor");
    assert_ne!(last.shape & CurveInstance::WORLD_BIT, 0);
    assert_eq!(
        last.x1,
        (i64::from(selected_tick) - i64::from(window.tick_lo)) as f32,
        "选中锚点必须保留精确 tick，不得被桶中心替代"
    );
    assert!((last.y1 - selected_value).abs() < 1e-6);
}

#[test]
fn lod_dense_same_tick_keeps_envelope_and_no_cross_bucket_diagonal() {
    let mut events = Vec::new();
    for (i, value) in [0.2f32, 0.9, 0.4, 0.7, 0.35].into_iter().enumerate() {
        events.push(AutomationEvent {
            id: i as u32 + 1,
            tick: 100,
            value,
            shape: SegmentShape::Step,
        });
    }
    events.push(AutomationEvent {
        id: 10,
        tick: 101,
        value: 0.3,
        shape: SegmentShape::Step,
    });
    // 跨过空桶 112..127。
    events.push(AutomationEvent {
        id: 11,
        tick: 130,
        value: 0.8,
        shape: SegmentShape::Step,
    });
    let lane = AutomationLane {
        target: AutomationTarget::CC { controller: 7 },
        track: 0,
        events,
    };
    let window = AutomationCurveWindow {
        tick_lo: 0,
        tick_hi: 256,
        lod_block: 16,
        tile_ticks: 256,
    };
    let make = |lod_block: u32| AutomationCurveInput {
        window: AutomationCurveWindow {
            lod_block,
            ..window
        },
        anchor_scale: crate::automation::ANCHOR_SCALE_DESKTOP,
        dark_mode: true,
        lanes: vec![AutomationCurveLaneInput::collect(
            &lane,
            AutomationCurveWindow {
                lod_block,
                ..window
            },
            1.0,
            0.0,
            80.0,
            &[[1.0; 4]],
            false,
            false,
            &[],
            AnchorSelection::None,
        )],
    };
    let raw = build_snapshot(1, &make(0));
    let lod = build_snapshot(1, &make(16));
    assert!(
        lod.instances.len() < raw.instances.len(),
        "同 tick 多事件桶应压缩：lod={} raw={}",
        lod.instances.len(),
        raw.instances.len()
    );
    let mut min_at_100 = f32::INFINITY;
    let mut max_at_100 = f32::NEG_INFINITY;
    for inst in lod
        .instances
        .iter()
        .filter(|i| i.shape & CurveInstance::WORLD_BIT != 0 && i.shape & 0xFF == 0)
    {
        if (inst.x1 - inst.x2).abs() < 1e-5 {
            if (inst.x1 - 100.0).abs() < 1e-5 {
                min_at_100 = min_at_100.min(inst.y1.min(inst.y2));
                max_at_100 = max_at_100.max(inst.y1.max(inst.y2));
            }
        } else {
            assert!(
                (inst.y1 - inst.y2).abs() < 1e-6,
                "全 Step 数据在 LOD 下不得出现跨桶斜线: ({}, {}) -> ({}, {})",
                inst.x1,
                inst.y1,
                inst.x2,
                inst.y2
            );
        }
    }
    assert!(
        min_at_100 <= 0.2 + 1e-6 && max_at_100 >= 0.9 - 1e-6,
        "同 tick 桶应保留 min..max 包络，实际 {min_at_100}..{max_at_100}"
    );
}

#[test]
fn manager_reuses_snapshot_within_window_and_prefetches_next_page() {
    let mut manager = AutomationCurveManager::default();
    let lane = lane_with_events(0, &(0..2000).map(|i| i * 40).collect::<Vec<_>>(), |i| {
        (i % 100) as f32 / 100.0
    });
    let colors = [[0.8, 0.4, 0.2, 1.0]];
    let mut build_calls = 0usize;
    let run = |manager: &mut AutomationCurveManager, scroll: u32, build_calls: &mut usize| {
        let plan = AutomationCurvePlan::new(99, scroll, scroll + 26_000, 0.05);
        let before = manager.generation();
        let update = manager.update(
            plan,
            |window| {
                *build_calls += 1;
                AutomationCurveInput {
                    window,
                    anchor_scale: 0.5,
                    dark_mode: true,
                    lanes: vec![AutomationCurveLaneInput::collect(
                        &lane,
                        window,
                        1.0,
                        0.0,
                        80.0,
                        &colors,
                        false,
                        false,
                        &[],
                        AnchorSelection::None,
                    )],
                }
            },
            None,
        );
        (update.sync_built, manager.generation() != before)
    };
    let (sync, changed) = run(&mut manager, 100_000, &mut build_calls);
    assert!(sync && changed && build_calls == 1);
    let plan_window = manager.current().expect("snapshot").window;
    let mut stable_scroll = 100_000u32;
    for step in 1..20 {
        let cand = 100_000 + step * 64;
        if AutomationCurveWindow::plan(cand, cand + 26_000, 0.05) == plan_window {
            let (sync, changed) = run(&mut manager, cand, &mut build_calls);
            assert!(!sync && !changed, "同页内平移不得重建或刷新");
            stable_scroll = cand;
        }
    }
    assert!(stable_scroll > 100_000, "应存在页内稳定区间");
    assert_eq!(build_calls, 1);
    // 本测试不等待后台线程，仅验证页内无重建；跨页由后台单在途请求处理。
}

#[test]
fn manager_prefetch_runs_on_worker_and_keeps_old_snapshot_until_ready() {
    let mut manager = AutomationCurveManager::default();
    let lane = lane_with_events(0, &(0..2000).map(|i| i * 40).collect::<Vec<_>>(), |i| {
        (i % 100) as f32 / 100.0
    });
    let colors = [[0.8, 0.4, 0.2, 1.0]];
    let build_calls = std::cell::Cell::new(0usize);
    let build = |window: AutomationCurveWindow| {
        build_calls.set(build_calls.get() + 1);
        AutomationCurveInput {
            window,
            anchor_scale: 0.5,
            dark_mode: true,
            lanes: vec![AutomationCurveLaneInput::collect(
                &lane,
                window,
                1.0,
                0.0,
                80.0,
                &colors,
                false,
                false,
                &[],
                AnchorSelection::None,
            )],
        }
    };
    let start = 100_000u32;
    let span = 26_000u32;
    let plan0 = AutomationCurvePlan::new(55, start, start + span, 0.05);
    let upd = manager.update(plan0, build, None);
    assert!(upd.sync_built && build_calls.get() == 1);
    let old_window = manager.current().expect("initial").window;
    // 找一个跨页但旧窗口仍覆盖新视口的滚动位置（生产预取场景）。
    let next = (1..200u32)
        .map(|step| start + step * 128)
        .find(|&cand| {
            let p = AutomationCurvePlan::new(55, cand, cand + span, 0.05);
            p.window != old_window && old_window.covers(p.visible_lo, p.visible_hi)
        })
        .expect("应存在跨页且旧窗口仍覆盖的视图");
    let plan1 = AutomationCurvePlan::new(55, next, next + span, 0.05);
    let update = manager.update(plan1, build, None);
    assert!(!update.sync_built, "旧快照仍覆盖时不得同步重建");
    assert_eq!(
        manager.current().expect("old").window,
        old_window,
        "worker 完成前继续使用旧快照"
    );
    assert!(build_calls.get() >= 2, "应把新窗口输入交给后台 worker");
    let deadline = Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let upd = manager.update(plan1, build, None);
        assert!(!upd.sync_built, "预取完成也不得在 UI 同步重建");
        if upd.accepted_prefetch {
            assert_eq!(manager.current().expect("new").window, plan1.window);
            break;
        }
        assert!(Instant::now() < deadline, "等待后台预取超时");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[test]
fn manager_reset_and_identity_switch_never_accept_stale_prefetch() {
    let mut manager = AutomationCurveManager::default();
    let lane = lane_with_events(0, &(0..2000).map(|i| i * 40).collect::<Vec<_>>(), |i| {
        (i % 100) as f32 / 100.0
    });
    let colors = [[0.8, 0.4, 0.2, 1.0]];
    let build = |window: AutomationCurveWindow| AutomationCurveInput {
        window,
        anchor_scale: 0.5,
        dark_mode: true,
        lanes: vec![AutomationCurveLaneInput::collect(
            &lane,
            window,
            1.0,
            0.0,
            80.0,
            &colors,
            false,
            false,
            &[],
            AnchorSelection::None,
        )],
    };
    let start = 100_000u32;
    let span = 26_000u32;
    let plan_old = AutomationCurvePlan::new(55, start, start + span, 0.05);
    assert!(manager.update(plan_old, build, None).sync_built);
    let old_window = manager.current().expect("initial").window;
    let next = (1..200u32)
        .map(|step| start + step * 128)
        .find(|&cand| {
            let p = AutomationCurvePlan::new(55, cand, cand + span, 0.05);
            p.window != old_window && old_window.covers(p.visible_lo, p.visible_hi)
        })
        .expect("应存在跨页预取视图");
    let plan_prefetch = AutomationCurvePlan::new(55, next, next + span, 0.05);
    assert!(!manager.update(plan_prefetch, build, None).sync_built);

    // 模拟切文档/清空：在途结果必须被取消且不能再被采纳。
    manager.reset();
    assert!(manager.current().is_none());
    let plan_new_doc = AutomationCurvePlan::new(99, start, start + span, 0.05);
    let upd = manager.update(plan_new_doc, build, None);
    assert!(upd.sync_built, "新文档首次应同步构建");
    assert_eq!(upd.snapshot.expect("new snapshot").identity, 99);
    let deadline = Instant::now() + std::time::Duration::from_millis(50);
    while Instant::now() < deadline {
        let upd = manager.update(plan_new_doc, build, None);
        assert!(!upd.accepted_prefetch, "旧文档预取不得覆盖新文档");
        assert_eq!(manager.current().expect("new snapshot").identity, 99);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

fn read_rgba(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<[u8; 4]> {
    use wgpu::*;
    let bytes_per_row = width * 4;
    let aligned_row = bytes_per_row.div_ceil(256) * 256;
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("am_world_readback"),
        size: u64::from(aligned_row) * u64::from(height),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        TexelCopyTextureInfo {
            texture,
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
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| {
        done2.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    assert!(done.load(std::sync::atomic::Ordering::SeqCst));
    let mapped = buffer.slice(..).get_mapped_range().expect("map");
    let mut out = Vec::with_capacity((width * height) as usize);
    for row in 0..height {
        let start = row as usize * aligned_row as usize;
        let row_data = &mapped[start..start + bytes_per_row as usize];
        for px in row_data.as_chunks::<4>().0 {
            out.push(*px);
        }
    }
    out
}

#[test]
fn world_snapshot_matches_pixel_path_across_pan_zoom_and_value_scroll() {
    use super::super::data_lines;
    use crate::InstanceRenderer;
    use crate::vertex::Uniforms;
    use yinhe_types::automation::SegmentShape;
    use yinhe_types::{AutomationPanelView, TimelineViewBase};

    let Some((device, queue)) = crate::cull::tests::headless_device() else {
        return;
    };
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let (width, height) = (240u32, 120u32);
    let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
    let colors = [[0.8f32, 0.4, 0.2, 1.0]];
    let ev = |tick: u32, value: f32, shape: SegmentShape| AutomationEvent {
        id: tick + 1,
        tick,
        value,
        shape,
    };
    let lane = AutomationLane {
        target: AutomationTarget::CC { controller: 7 },
        track: 0,
        events: vec![
            ev(10, 0.2, SegmentShape::Step),
            ev(20, 0.8, SegmentShape::Step),
            ev(35, 0.25, SegmentShape::linear_curve()),
            ev(55, 0.9, SegmentShape::Step),
            ev(70, 0.4, SegmentShape::Step),
        ],
    };
    let y_offset = 6.0f32;
    let mut view = AutomationPanelView {
        base: TimelineViewBase {
            pixels_per_tick: 1.2,
            scroll_x: 0.0,
            scroll_y: 0.0,
            left_panel_width: 24.0,
            dirty: false,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        panel_height: 100.0,
        selected_target: AutomationTarget::CC { controller: 7 },
        show_velocity: false,
        dirty: false,
        value_zoom: 1.0,
        value_scroll: 0.0,
        y_offset,
        anchor_sel_rects: Vec::new(),
        anchor_members: None,
        materialized_anchor_rects: 0,
    };
    let window = AutomationCurveWindow {
        tick_lo: 0,
        tick_hi: 1000,
        lod_block: 0,
        tile_ticks: 4096,
    };
    let input = AutomationCurveInput {
        window,
        anchor_scale: crate::automation::ANCHOR_SCALE_DESKTOP,
        dark_mode: true,
        lanes: vec![AutomationCurveLaneInput::collect(
            &lane,
            window,
            1.0,
            y_offset,
            view.panel_height,
            &colors,
            true,
            false,
            &[],
            AnchorSelection::None,
        )],
    };
    let snapshot = build_snapshot(42, &input);
    let theme = renderer.theme().clone();

    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("am_world_target"),
        size: wgpu::Extent3d {
            width,
            height,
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

    let cases = [
        (1.2f64, 0.0f64, 1.0f32, 0.0f32),
        (1.2, 30.0, 1.0, 0.0),
        (0.7, 12.0, 2.0, 0.2),
        (2.4, 55.0, 1.5, 0.1),
    ];
    for (case_idx, &(ppu, scroll, value_zoom, value_scroll)) in cases.iter().enumerate() {
        view.base.pixels_per_tick = ppu;
        view.base.scroll_x = scroll;
        view.value_zoom = value_zoom;
        view.value_scroll = value_scroll;
        let (tick_origin, rel_scroll) = yinhe_types::split_time_scroll(scroll, ppu);
        let uniforms = Uniforms {
            width: width as f32,
            height: height as f32,
            scroll_x: rel_scroll,
            scroll_y: 0.0,
            pixels_per_tick: ppu as f32,
            keyboard_width: 24.0,
            mode: 0,
            tick_origin,
            track_count: 1,
            value_zoom,
            value_scroll,
            ..Default::default()
        };

        // 旧像素路径（重新按当前视口构造）。
        let mut pixel_instances = Vec::new();
        data_lines::build_data_lines(
            &mut pixel_instances,
            width as f32,
            height as f32,
            &view,
            &[&lane],
            1.0,
            &[true],
            &colors,
            true,
            crate::automation::ANCHOR_SCALE_DESKTOP,
            None,
            AnchorSelection::None,
            data_lines::LINE_ALPHA,
            &theme,
        );
        renderer.upload_curve_layer(0, 0, |out| out.extend_from_slice(&pixel_instances));
        renderer.upload_uniforms(uniforms);
        renderer.upload_track_colors(&colors);
        let mut enc = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc, &target_view, width, height);
        queue.submit([enc.finish()]);
        let old_px = read_rgba(&device, &queue, &target, width, height);

        // 世界路径：同一个快照不重建，仅换 uniforms 覆盖平移/缩放/值域滚动。
        renderer.upload_curve_layer(0, 777, |out| out.extend_from_slice(&snapshot.instances));
        renderer.upload_uniforms(uniforms);
        let mut enc = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc, &target_view, width, height);
        queue.submit([enc.finish()]);
        let new_px = read_rgba(&device, &queue, &target, width, height);

        let old_ink = old_px.iter().filter(|p| p[3] > 16).count();
        let new_ink = new_px.iter().filter(|p| p[3] > 16).count();
        assert!(old_ink > 80, "case {case_idx} 旧路径应有可见曲线");
        assert!(
            new_ink > 0 && new_ink * 10 >= old_ink * 8 && new_ink * 10 <= old_ink * 12,
            "case {case_idx} 世界路径可见像素量偏差过大: new={new_ink} old={old_ink}"
        );
        let diff = old_px
            .iter()
            .zip(new_px.iter())
            .filter(|(a, b)| {
                a.iter()
                    .zip(b.iter())
                    .any(|(x, y)| u8::abs_diff(*x, *y) > 24)
            })
            .count();
        assert!(
            diff * 100 <= old_px.len(),
            "case {case_idx} 世界/像素路径差异像素 {diff}/{} 过大",
            old_px.len()
        );
    }
}

#[test]
fn world_snapshot_renders_beyond_q27_tick_limit_and_pans_with_same_snapshot() {
    use super::super::prepare::{AutomationPrepStats, prepare_with_stats};
    use crate::InstanceRenderer;
    use yinhe_types::{AutomationPanelView, TimelineViewBase};

    let Some((device, queue)) = crate::cull::tests::headless_device() else {
        return;
    };
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let (width, height) = (240u32, 100u32);
    let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
    // 远超旧 Q27.5 上限 134,217,727；且为 256 的整数倍便于页内平移。
    let base_tick = 3_000_000_000u32;
    assert!(base_tick > (u32::MAX >> 5));
    let ev = |delta: u32, value: f32| AutomationEvent {
        id: delta + 1,
        tick: base_tick + delta,
        value,
        shape: SegmentShape::Step,
    };
    let lane = AutomationLane {
        target: AutomationTarget::CC { controller: 7 },
        track: 0,
        events: vec![ev(10, 0.8), ev(60, 0.2), ev(140, 0.8), ev(200, 0.2)],
    };
    let colors = [[0.8f32, 0.4, 0.2, 1.0]];
    let visible = [true];
    let selected_tracks = std::collections::HashSet::new();
    let make_view = |scroll: f64| AutomationPanelView {
        base: TimelineViewBase {
            pixels_per_tick: 1.0,
            scroll_x: scroll,
            scroll_y: 0.0,
            left_panel_width: 20.0,
            dirty: false,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        panel_height: height as f32,
        selected_target: AutomationTarget::CC { controller: 7 },
        show_velocity: false,
        dirty: false,
        value_zoom: 1.0,
        value_scroll: 0.0,
        y_offset: 0.0,
        anchor_sel_rects: Vec::new(),
        anchor_members: None,
        materialized_anchor_rects: 0,
    };
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("am_huge_tick_target"),
        size: wgpu::Extent3d {
            width,
            height,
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
    let draw_and_read = |renderer: &mut InstanceRenderer| -> Vec<[u8; 4]> {
        let mut enc = device.create_command_encoder(&Default::default());
        renderer.draw(&mut enc, &target_view, width, height);
        queue.submit([enc.finish()]);
        read_rgba(&device, &queue, &target, width, height)
    };
    let alpha_at = |px: &[[u8; 4]], x: u32, y: u32| px[(y * width + x) as usize][3];

    let mut view = make_view(f64::from(base_tick));
    let mut stats = AutomationPrepStats::default();
    let rebuilt = prepare_with_stats(
        &mut renderer,
        0,
        width,
        height,
        &view,
        &[&lane],
        None,
        &visible,
        &selected_tracks,
        &colors,
        1.0,
        3.0,
        false,
        0.5,
        1.0,
        None,
        1,
        1,
        AnchorSelection::None,
        None,
        &[],
        0,
        &mut stats,
    );
    assert!(rebuilt && stats.sync_build);
    let origin = renderer.automation_curve_tick_origin();
    assert!(
        origin > (u32::MAX >> 5),
        "快照窗口原点应在超大 tick 区域，实际 {origin}"
    );
    let px = draw_and_read(&mut renderer);
    assert!(alpha_at(&px, 50, 20) > 0, "大 tick 下 0.8 水平段应可见");
    assert!(alpha_at(&px, 120, 80) > 0, "大 tick 下 0.2 水平段应可见");
    assert!(alpha_at(&px, 160, 50) > 0, "大 tick 下跳变竖线应可见");
    assert!(alpha_at(&px, 180, 20) > 0, "大 tick 下后段 0.8 应可见");
    assert_eq!(alpha_at(&px, 120, 20), 0, "两段之间不应出现错误水平线");

    // 同一分页内平移 20 tick：复用快照，仅 uniforms 滚动变化。
    view.base.scroll_x = f64::from(base_tick + 20);
    let mut stats2 = AutomationPrepStats::default();
    let rebuilt2 = prepare_with_stats(
        &mut renderer,
        0,
        width,
        height,
        &view,
        &[&lane],
        None,
        &visible,
        &selected_tracks,
        &colors,
        1.0,
        3.0,
        false,
        0.5,
        1.0,
        None,
        1,
        1,
        AnchorSelection::None,
        None,
        &[],
        0,
        &mut stats2,
    );
    assert!(!rebuilt2 && !stats2.sync_build && stats2.layers_rebuilt == 0);
    assert_eq!(
        renderer.automation_curve_tick_origin(),
        origin,
        "页内平移不应改变快照窗口原点"
    );
    let px2 = draw_and_read(&mut renderer);
    assert!(alpha_at(&px2, 100, 80) > 0, "平移后 0.2 水平段应左移");
    assert!(alpha_at(&px2, 160, 20) > 0, "平移后 0.8 水平段应可见");
    assert_eq!(alpha_at(&px2, 160, 80), 0, "平移后原本 0.2 段位置应无残留");
    assert_eq!(alpha_at(&px2, 160, 50), 0, "平移后原竖线位置应无残留");
}
