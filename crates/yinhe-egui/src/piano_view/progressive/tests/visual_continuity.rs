use super::low_load::{LowLoadFixture, compare_plan_with_reference};
use super::*;

fn read_front(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    render_ctx: &crate::render_context::RenderContext,
    viewport: (u32, u32),
) -> Vec<[u8; 4]> {
    read_rgba(
        device,
        queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    )
}

fn assert_visible_preview(paint: &PaintPlan, what: &str) {
    assert!(
        matches!(paint, PaintPlan::Preview(_) | PaintPlan::Horizontal(_)),
        "{what}: 隐藏重建期间必须继续显示旧画面预览，实际 {paint:?}"
    );
}

/// 取一帧并等待提交完成；返回显示计划与当前前缓冲像素。
#[allow(clippy::too_many_arguments)] // 测试上下文透传参数
fn step_frame(
    state: &mut ProgressiveState,
    renderer: &mut yinhe_wgpu::InstanceRenderer,
    render_ctx: &mut crate::render_context::RenderContext,
    budget: &mut crate::paint_budget::SharedFrameBudget,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    u: &Uniforms,
    viewport: (u32, u32),
) -> (FrameOutput, Vec<[u8; 4]>) {
    let out = run_progressive_frame_sig(
        state, renderer, render_ctx, budget, u, viewport, 11, 11, false,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let raw = read_front(device, queue, render_ctx, viewport);
    (out, raw)
}

fn run_case(make_target: impl FnOnce(Uniforms) -> Uniforms, name: &str) {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some(fx) = rich_fixture(viewport) else {
        return;
    };
    let RichFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    let target = make_target(base);

    // 初始完整画面；再走一帧同视口建立 prev_scene 并清掉首批完成回调。
    let _ = step_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &device,
        &queue,
        &base,
        viewport,
    );
    let _ = step_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &device,
        &queue,
        &base,
        viewport,
    );
    assert!(state.prev_scene.is_some());
    let old_raw = read_front(&device, &queue, &render_ctx, viewport);
    let old_note_px = old_raw
        .iter()
        .filter(|p| p[0] > 8 || p[1] > 8 || p[2] > 8)
        .count();
    assert!(old_note_px > 0, "{name}: 初始画面应有音符");
    assert!(
        !render_ctx.back_buffer_stats().0,
        "{name}: 常态单纹理不应预分配后缓冲"
    );

    // 超预算：整帧渐进重绘，但旧画面必须一直保留到交换。
    state.record_gpu_ms_per_chunk(100.0, 1);

    // 第一帧输入变化：即使暂时不启动 detail，也必须继续显示旧画面。
    let (out, raw) = step_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &device,
        &queue,
        &target,
        viewport,
    );
    assert_visible_preview(&out.paint, &format!("{name} 输入首帧"));
    if raw != old_raw {
        let diff = raw
            .iter()
            .zip(old_raw.iter())
            .filter(|(a, b)| a != b)
            .count();
        eprintln!(
            "[dbg {name}] input first diff={diff} old_note={} new_note={} detail={} visible={:?} back={} paint={:?}",
            old_raw
                .iter()
                .filter(|p| p[0] > 8 || p[1] > 8 || p[2] > 8)
                .count(),
            raw.iter()
                .filter(|p| p[0] > 8 || p[1] > 8 || p[2] > 8)
                .count(),
            state.detail().is_some(),
            state.detail().map(|d| d.visible),
            render_ctx.back_buffer_stats().0,
            out.paint
        );
    }
    assert!(raw == old_raw, "{name}: 输入首帧不得清空前缓冲");
    assert!(
        !render_ctx.back_buffer_stats().0,
        "{name}: 仅视图移动本身不应申请后缓冲"
    );

    let mut saw_hidden = false;
    let mut frames = 0usize;
    loop {
        let (out, raw) = step_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &device,
            &queue,
            &target,
            viewport,
        );
        frames += 1;
        assert!(frames < 200, "{name}: 渐进补全应在有限帧内完成");
        if raw == old_raw {
            assert_visible_preview(&out.paint, &format!("{name} 中间帧#{frames}"));
            if let Some(detail) = state.detail() {
                assert!(!detail.visible, "{name}: 有旧画面时必须隐藏到后缓冲");
                assert!(
                    render_ctx.back_buffer_stats().0,
                    "{name}: 隐藏渐进期间应存在按需后缓冲"
                );
                saw_hidden = true;
            } else {
                // 最后一批在途 / 等待交换，仍显示旧前缓冲。
                assert!(
                    state.swap_pending().is_some() || state.in_flight.is_some(),
                    "{name}: 前缓冲未交换时应仍在补全或等待交换"
                );
            }
            continue;
        }

        // 前缓冲内容变化只允许发生在最终整体交换，且交换后立即回到单纹理。
        assert!(saw_hidden, "{name}: 应实际走过隐藏渐进");
        assert!(state.detail().is_none(), "{name}: 交换后不应仍有 detail");
        assert!(
            state.swap_pending().is_none(),
            "{name}: 交换后不应仍有等待交换结果"
        );
        assert!(
            !render_ctx.back_buffer_stats().0,
            "{name}: 交换后应立即释放后缓冲"
        );
        assert_eq!(
            render_ctx.back_allocations(),
            1,
            "{name}: 一次重建只应分配一张后缓冲"
        );
        let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &target);
        let (mismatches, _) =
            compare_plan_with_reference(&out.paint, &target, viewport, &raw, &reference);
        assert_eq!(mismatches, 0, "{name}: 交换后的画面应与完整绘制逐像素一致");
        return;
    }
}

#[test]
fn hidden_rebuild_preserves_old_pixels_for_horizontal_vertical_and_dual_zoom() {
    run_case(
        |mut u| {
            u.pixels_per_tick = 3.0;
            u.scroll_x = 240.0;
            u
        },
        "横向缩放",
    );
    run_case(
        |mut u| {
            u.key_height = 16.0;
            u.scroll_y = 1094.0;
            u
        },
        "纵向缩放",
    );
    run_case(
        |mut u| {
            u.pixels_per_tick = 3.0;
            u.scroll_x = 240.0;
            u.key_height = 16.0;
            u.scroll_y = 1094.0;
            u
        },
        "双轴缩放",
    );
}

/// 尺寸切换（如面板展开收起）由共享呈现层保留旧纹理预览：GPU 在途或新画面
/// 尚未提交时不得变空白，新目标提交后再交接并释放旧纹理；连续缩放只保留
/// 最初显示的那张旧纹理。
#[test]
fn size_change_keeps_retired_preview_until_new_target_ready() {
    use crate::paint_budget::SharedFrameBudget;
    use std::sync::atomic::AtomicBool;

    let viewport = (320u32, 200u32);
    let Some(fx) = rich_fixture(viewport) else {
        return;
    };
    let RichFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        mut base,
    } = fx;
    base.width = viewport.0 as f32;
    base.height = viewport.1 as f32;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();

    for _ in 0..2 {
        let _ = run_progressive_frame_sig(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
            viewport,
            11,
            11,
            false,
        );
    }
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let old_raw = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    assert!(
        old_raw.iter().any(|p| p[0] > 8 || p[1] > 8 || p[2] > 8),
        "初始画面应有音符"
    );
    let old_texture_id = render_ctx.preview_texture_id();

    // 模拟上一帧提交仍在途：尺寸切换当帧无法提交新目标画面。
    state.in_flight = Some(InFlight {
        done: std::sync::Arc::new(AtomicBool::new(false)),
        done_at: std::sync::Arc::new(std::sync::Mutex::new(None)),
        started: Instant::now(),
        chunks: 1,
        update_budget: false,
        timing_id: None,
        waited_frames: 0,
    });

    // 面板展开/收起连续两帧改变尺寸：交接预览始终是最初那张有效画面。
    render_ctx.ensure_size(viewport.0, 150);
    assert!(render_ctx.has_retired());
    assert_eq!(render_ctx.preview_texture_id(), old_texture_id);
    render_ctx.ensure_size(viewport.0, 160);
    assert!(render_ctx.has_retired());
    assert_eq!(
        render_ctx.preview_texture_id(),
        old_texture_id,
        "连续缩放不得释放正在交接显示的旧纹理"
    );

    let mut resized = base;
    resized.height = 160.0;
    let new_viewport = (viewport.0, 160);
    let out = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &resized,
        new_viewport,
        11,
        11,
        false,
    );
    let PaintPlan::Preview(placement) = &out.paint else {
        panic!("尺寸切换当帧应保留旧画面预览，实际 {:?}", out.paint);
    };
    assert!((placement.min_x).abs() < 1e-3);
    assert!((placement.min_y).abs() < 1e-3);
    assert!((placement.size_x - viewport.0 as f32).abs() < 1e-3);
    assert!((placement.size_y - viewport.1 as f32).abs() < 1e-3);
    assert_eq!(render_ctx.preview_texture_id(), old_texture_id);
    let shown = read_rgba(
        &device,
        &queue,
        render_ctx.display_texture(),
        viewport.0,
        viewport.1,
    );
    assert_eq!(shown, old_raw, "交接预览应仍是旧尺寸完整画面");

    // GPU 完成后新目标同步整帧绘制并在当帧完成交接。
    state.in_flight = None;
    let out = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &resized,
        new_viewport,
        11,
        11,
        false,
    );
    assert!(
        matches!(out.paint, PaintPlan::Preview(_)),
        "新画面提交后应显示新目标，实际 {:?}",
        out.paint
    );
    assert!(!render_ctx.has_retired(), "交接完成后应释放旧纹理");
    assert_ne!(render_ctx.preview_texture_id(), old_texture_id);
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let raw = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        new_viewport.0,
        new_viewport.1,
    );
    let reference = render_full_reference(&wgpu_state, &mut renderer, new_viewport, &resized);
    let (mismatches, _) =
        compare_plan_with_reference(&out.paint, &resized, new_viewport, &raw, &reference);
    assert_eq!(mismatches, 0, "交接后的新尺寸画面应与完整绘制逐像素一致");
}

/// 连续缩放取消旧任务时直接复用已有 back，不反复申请/释放纹理；
/// 过时视口结果不得覆盖新画面，最终只交换最新视口结果。
#[test]
fn continuous_zoom_reuses_back_discards_stale_result_and_swaps_latest() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some(fx) = rich_fixture(viewport) else {
        return;
    };
    let RichFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    let _ = step_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &device,
        &queue,
        &base,
        viewport,
    );
    let _ = step_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &device,
        &queue,
        &base,
        viewport,
    );
    let old_raw = read_front(&device, &queue, &render_ctx, viewport);
    state.record_gpu_ms_per_chunk(100.0, 1);

    let mut view_a = base;
    view_a.pixels_per_tick = 3.0;
    view_a.scroll_x = 240.0;
    let mut view_b = view_a;
    view_b.pixels_per_tick = 3.5;

    // 输入 A 首帧：投影变化，保留旧预览；第二帧停稳才开始隐藏补全。
    let (out, _) = step_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &device,
        &queue,
        &view_a,
        viewport,
    );
    assert_visible_preview(&out.paint, "A 输入首帧");
    let (out, raw) = step_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &device,
        &queue,
        &view_a,
        viewport,
    );
    assert_visible_preview(&out.paint, "A 隐藏补全");
    assert_eq!(raw, old_raw);
    assert!(state.detail().is_some());
    assert!(render_ctx.back_buffer_stats().0);
    let allocs_after_first = render_ctx.back_allocations();
    assert_eq!(allocs_after_first, 1);

    // 切到 B：取消 A 任务但保留 back 供 B 复用。
    let (out, raw) = step_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &device,
        &queue,
        &view_b,
        viewport,
    );
    assert_visible_preview(&out.paint, "切到 B 首帧");
    assert!(raw == old_raw, "取消 A 任务不得清空前缓冲");
    assert!(state.detail().is_none(), "A 的未完成 detail 应立即取消");
    assert!(render_ctx.back_buffer_stats().0, "连续缩放应保留 back");
    assert_eq!(render_ctx.back_allocations(), 1, "不得重新申请 back");

    // B 停稳并推进到最后一个批次已提交（swap_pending），但先不交换：
    // 在交换前再次改变投影比例 B2，验证过时结果不会覆盖前缓冲。
    let (_, _) = step_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &device,
        &queue,
        &view_b,
        viewport,
    );
    let mut guard = 0;
    while state.swap_pending().is_none() {
        let (out, raw) = step_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &device,
            &queue,
            &view_b,
            viewport,
        );
        guard += 1;
        assert!(guard < 200, "B 应能推进到等待交换");
        if state.swap_pending().is_none() {
            assert!(raw == old_raw, "等待交换期间不得修改前缓冲");
            assert_visible_preview(&out.paint, "B 中间帧");
        } else {
            // 最后一批提交的当帧仍显示旧画面。
            assert!(raw == old_raw, "最后一批提交当帧不得修改前缓冲");
        }
    }
    assert!(render_ctx.back_buffer_stats().0);
    assert_eq!(render_ctx.back_allocations(), 1);

    let mut view_b2 = view_b;
    view_b2.pixels_per_tick = 4.0;
    state.force_chunk_budget(1);
    let (out, raw) = step_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &device,
        &queue,
        &view_b2,
        viewport,
    );
    if raw != old_raw {
        let diff = raw
            .iter()
            .zip(old_raw.iter())
            .filter(|(a, b)| a != b)
            .count();
        eprintln!(
            "[dbg stale] diff={diff} old_note={} new_note={} detail={} swap={} back={} alloc={} paint={:?}",
            old_raw
                .iter()
                .filter(|p| p[0] > 8 || p[1] > 8 || p[2] > 8)
                .count(),
            raw.iter()
                .filter(|p| p[0] > 8 || p[1] > 8 || p[2] > 8)
                .count(),
            state.detail().is_some(),
            state.swap_pending().is_some(),
            render_ctx.back_buffer_stats().0,
            render_ctx.back_allocations(),
            out.paint
        );
    }
    assert!(raw == old_raw, "过时的 B 结果不得覆盖前缓冲");
    assert_visible_preview(&out.paint, "拒绝过时 B 结果");
    assert!(state.swap_pending().is_none());
    assert!(render_ctx.back_buffer_stats().0, "过时结果应保留 back 复用");
    assert_eq!(render_ctx.back_allocations(), 1);

    // B2 停稳后复用同一张 back 完成并交换。
    let (out, raw) = step_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &device,
        &queue,
        &view_b2,
        viewport,
    );
    assert!(raw == old_raw, "B2 首帧不得清空前缓冲");
    assert_visible_preview(&out.paint, "B2 隐藏补全");
    assert_eq!(render_ctx.back_allocations(), 1);

    let mut finished = false;
    let mut done_frames = 0;
    while !finished {
        let (out, raw) = step_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &device,
            &queue,
            &view_b2,
            viewport,
        );
        done_frames += 1;
        assert!(done_frames < 200, "B2 应在有限帧内完成");
        if raw == old_raw {
            assert_visible_preview(&out.paint, "B2 中间帧");
            continue;
        }
        // 最终交换完成后：单纹理、back 释放、像素等于 B2 完整绘制。
        assert!(state.detail().is_none());
        assert!(state.swap_pending().is_none());
        assert!(!render_ctx.back_buffer_stats().0, "最终交换后应释放后缓冲");
        assert_eq!(render_ctx.back_allocations(), 1);
        let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &view_b2);
        let (mismatches, _) =
            compare_plan_with_reference(&out.paint, &view_b2, viewport, &raw, &reference);
        assert_eq!(mismatches, 0, "最终应显示最新 B2 视口的精确画面");
        finished = true;
    }
}

/// 连续平移/播放滚动期间隐藏渐进也必须能完成交换，不能因视图持续变化
/// 被永久取消而停在无限 Clamp；交换后继续用单纹理循环寻址追平最新视口。
#[test]
fn moving_pan_swaps_completed_back_then_converges_without_reallocating() {
    use super::low_load::{LowLoadScene, low_load_fixture};
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (800u32, 200u32);
    let Some(fx) = low_load_fixture(viewport, LowLoadScene::Dense10k, 60.0) else {
        return;
    };
    let LowLoadFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    for _ in 0..2 {
        let _ = step_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &device,
            &queue,
            &base,
            viewport,
        );
    }
    let old_raw = read_front(&device, &queue, &render_ctx, viewport);
    state.record_gpu_ms_per_chunk(100.0, 1);

    let mut view = base;
    view.pixels_per_tick = 3.0;
    for _ in 0..2 {
        let _ = step_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &device,
            &queue,
            &view,
            viewport,
        );
    }
    assert!(state.detail().is_some());
    assert!(render_ctx.back_buffer_stats().0);
    assert_eq!(render_ctx.back_allocations(), 1);

    let mut swapped = false;
    for step in 0..80u32 {
        // 持续平移（模拟播放跟随滚动）：同比例、时间区间仍重叠。
        view.scroll_x += 6.0;
        let (out, raw) = step_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &device,
            &queue,
            &view,
            viewport,
        );
        if raw != old_raw {
            swapped = true;
            assert!(
                matches!(out.paint, PaintPlan::Preview(_) | PaintPlan::Horizontal(_)),
                "持续平移交换后仍应显示有效画面"
            );
            break;
        }
        assert_visible_preview(&out.paint, &format!("平移第 {step} 帧"));
    }
    assert!(swapped, "持续平移期间隐藏渐进也必须能够完成交换");
    assert_eq!(render_ctx.back_allocations(), 1);
    assert!(
        !render_ctx.back_buffer_stats().0,
        "交换后应释放后缓冲，之后由单纹理循环寻址追平"
    );

    // 停在整数像素平移位置，继续用现有单纹理收敛到最新视口，不得再申请 back。
    view.scroll_x = base.scroll_x + 40.0;
    let mut converged = false;
    for _ in 0..80 {
        let (out, raw) = step_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &device,
            &queue,
            &view,
            viewport,
        );
        assert_eq!(render_ctx.back_allocations(), 1);
        assert!(!render_ctx.back_buffer_stats().0);
        if !matches!(out.paint, PaintPlan::Horizontal(_) | PaintPlan::Preview(_)) {
            continue;
        }
        let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &view);
        let (mismatches, _) =
            compare_plan_with_reference(&out.paint, &view, viewport, &raw, &reference);
        if mismatches == 0 {
            converged = true;
            break;
        }
    }
    assert!(converged, "持续平移停止后应最终收敛到最新视口精确画面");
}

/// 播放跟随期间缩放一次后持续改变 scroll_x（绝不提供静止帧），必须解除
/// 旧横向画布的整帧暂缓，启动隐藏补全并完成交换，不能永久停在 Clamp。
#[test]
fn playing_pan_after_zoom_starts_hidden_fill_and_swaps_without_stable_frame() {
    use super::low_load::{LowLoadFixture, LowLoadScene, low_load_fixture};
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (800u32, 200u32);
    let Some(fx) = low_load_fixture(viewport, LowLoadScene::Dense10k, 60.0) else {
        return;
    };
    let LowLoadFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    for _ in 0..2 {
        let _ = step_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &device,
            &queue,
            &base,
            viewport,
        );
    }
    assert!(
        state.horizontal().is_some(),
        "初始完整帧应建立可平移的单纹理横向画布"
    );
    assert!(
        !render_ctx.back_buffer_stats().0,
        "常态单纹理不应预分配后缓冲"
    );
    let old_raw = read_front(&device, &queue, &render_ctx, viewport);

    // 强制整帧超预算（每 chunk 100ms，预算仅 1 chunk）。
    state.record_gpu_ms_per_chunk(100.0, 1);
    let mut view = base;
    view.pixels_per_tick *= 1.5;
    let mut saw_hidden_detail = false;
    let mut saw_texture_progress = false;
    let mut swapped = false;
    let updates_before = state.perf_snapshot().texture_updates;
    for step in 0..80u32 {
        // 播放跟随持续滚动：包括缩放当帧在内，每一帧 scroll_x 都在变化。
        view.scroll_x += 6.0;
        let (out, raw) = step_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &device,
            &queue,
            &view,
            viewport,
        );
        if let Some(detail) = state.detail() {
            assert!(!detail.visible, "第 {step} 帧隐藏补全必须写入后缓冲");
            saw_hidden_detail = true;
            assert!(render_ctx.back_buffer_stats().0, "隐藏补全应存在后缓冲");
        }
        if state.perf_snapshot().texture_updates > updates_before {
            saw_texture_progress = true;
        }
        if raw != old_raw {
            swapped = true;
            assert_eq!(
                render_ctx.back_allocations(),
                1,
                "持续平移缩放补全只应分配一次后缓冲"
            );
            assert!(
                !render_ctx.back_buffer_stats().0,
                "交换完成后应立即释放后缓冲"
            );
            break;
        }
        assert_visible_preview(&out.paint, &format!("持续平移缩放第 {step} 帧"));
    }
    assert!(
        saw_hidden_detail,
        "缩放后持续平移仍应启动隐藏补全（旧条件会把每帧都当成投影变化）"
    );
    assert!(
        saw_texture_progress,
        "持续平移期间隐藏补全必须实际推进纹理写入"
    );
    assert!(
        swapped,
        "播放跟随持续平移、不提供静止帧时也必须在有限帧内交换新画面"
    );
    assert_eq!(render_ctx.back_allocations(), 1);
}

/// 隐藏渐进等待交换时数据/内容指纹变化：过时结果必须丢弃并释放 back，
/// 不允许旧画面交换覆盖新状态。
#[test]
fn changed_content_discards_pending_back_without_swap() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some(fx) = rich_fixture(viewport) else {
        return;
    };
    let RichFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    for _ in 0..2 {
        let _ = step_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &device,
            &queue,
            &base,
            viewport,
        );
    }
    state.record_gpu_ms_per_chunk(100.0, 1);
    let mut view = base;
    view.pixels_per_tick = 3.0;
    view.scroll_x = 240.0;
    for _ in 0..2 {
        let _ = step_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &device,
            &queue,
            &view,
            viewport,
        );
    }
    let mut guard = 0;
    while state.swap_pending().is_none() {
        let _ = step_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &device,
            &queue,
            &view,
            viewport,
        );
        guard += 1;
        assert!(guard < 100);
    }
    // 内容指纹变化（如选区/配色改变）：在下一 UI 帧判定过时并释放 back。
    let out = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &view,
        viewport,
        99,
        11,
        false,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(state.swap_pending().is_none());
    // 新内容在统一预算下进入渐进补全（不再绕过预算同步整帧），旧待交换
    // 结果已被丢弃；前缓冲继续保留为预览，新任务使用新的隐藏后缓冲。
    assert!(
        state.detail().is_some(),
        "超预算的样式变化应进入渐进补全而不是阻塞整帧重绘"
    );
    assert!(
        matches!(out.paint, PaintPlan::Preview(_) | PaintPlan::Horizontal(_)),
        "新渐进任务期间应保留旧前缓冲预览"
    );
    assert!(
        render_ctx.back_buffer_stats().0,
        "隐藏渐进需要后缓冲承载新内容"
    );
}
