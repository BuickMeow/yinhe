use super::low_load::{
    LowLoadFixture, LowLoadScene, compare_plan_with_reference, low_load_fixture,
};
use super::*;

/// 预算锁定时平移仍可单次提交多段切片；缩放在 GPU 空闲时直接整帧原子重绘。
#[test]
fn forced_budget_batches_multi_slices_and_zoom_is_atomic() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (1400u32, 200u32);
    let Some(fx) = low_load_fixture(viewport, LowLoadScene::Sparse100, 60.0) else {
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
    let _ = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        37,
        37,
        false,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(state.horizontal().is_some());
    state.force_chunk_budget(256);
    let sx = f64::from(viewport.0) / f64::from(base.width);
    let kb_phys = physical_keyboard_px(&base, viewport);

    let mut shifted = base;
    shifted.scroll_x += (320.0 / sx) as f32;
    let target = state
        .horizontal_test_shift_floor(&shifted, viewport)
        .expect("初始横向锚点");
    let updates_before = state.perf_snapshot().texture_updates;
    let out = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &shifted,
        viewport,
        37,
        37,
        false,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let (covered, pending) = state.horizontal_test_status().expect("横向状态");
    assert_eq!(covered, target, "一帧内应推进完整目标覆盖区");
    assert!(!pending);
    assert!(
        (covered as f64) > kb_phys as f64,
        "单帧推进宽度应大于键盘宽度（kb={kb_phys}, covered={covered}）"
    );
    let updates_after = state.perf_snapshot().texture_updates;
    assert_eq!(updates_after - updates_before, 1, "多切片应合并在一次提交");
    let raw = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &shifted);
    let (mismatches, _) =
        compare_plan_with_reference(&out.paint, &shifted, viewport, &raw, &reference);
    assert_eq!(mismatches, 0, "多切片合批后像素应与完整绘制一致");

    // 缩放不受 chunk 预算拆分影响：GPU 空闲时整帧原子重绘一次完成。
    let mut zoomed = shifted;
    zoomed.pixels_per_tick = 2.6;
    let zoom_updates_before = state.perf_snapshot().texture_updates;
    let out = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &zoomed,
        viewport,
        37,
        37,
        false,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert_eq!(
        state.perf_snapshot().texture_updates - zoom_updates_before,
        1,
        "缩放应一次提交完成整帧重绘"
    );
    assert!(matches!(out.paint, PaintPlan::Preview(_)));
    let raw = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &zoomed);
    let (mismatches, _) =
        compare_plan_with_reference(&out.paint, &zoomed, viewport, &raw, &reference);
    assert_eq!(mismatches, 0, "整帧缩放后像素应与完整绘制一致");
}

/// 连续缩放期间每次倍率变化都以原子整帧收敛，不出现混合旧/新区域的中间画面。
#[test]
fn continuous_zoom_converges_atomically() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (1400u32, 200u32);
    let Some(fx) = low_load_fixture(viewport, LowLoadScene::Sparse100, 60.0) else {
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
    let _ = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        41,
        41,
        false,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(state.horizontal().is_some());
    state.force_chunk_budget(4);
    let mut ppu = 2.0f32;
    for step in 0..24u32 {
        ppu *= if step % 2 == 0 { 1.03 } else { 0.985 };
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let mut u = base;
        u.pixels_per_tick = ppu;
        let out = run_progressive_frame_sig(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &u,
            viewport,
            41,
            41,
            false,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        // GPU 空闲时每帧直接整帧更新；若上一提交仍在途，则只显示旧画面拉伸。
        assert!(matches!(
            out.paint,
            PaintPlan::Preview(_) | PaintPlan::Horizontal(_)
        ));
        if matches!(out.paint, PaintPlan::Preview(_)) {
            let raw = read_rgba(
                &device,
                &queue,
                render_ctx.front_texture(),
                viewport.0,
                viewport.1,
            );
            let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &u);
            let (mismatches, _) =
                compare_plan_with_reference(&out.paint, &u, viewport, &raw, &reference);
            assert_eq!(mismatches, 0, "第 {step} 步缩放后应为精确当前画面");
        }
    }
    let mut u = base;
    u.pixels_per_tick = ppu;
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let out = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &u,
        viewport,
        41,
        41,
        false,
    );
    assert!(matches!(
        out.paint,
        PaintPlan::Preview(_) | PaintPlan::Horizontal(_)
    ));
    let raw = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &u);
    let (mismatches, _) = compare_plan_with_reference(&out.paint, &u, viewport, &raw, &reference);
    assert_eq!(mismatches, 0, "连续缩放收敛后应与完整绘制逐像素一致");
}

/// GPU 忙时缩放只显示旧纹理拉伸，纹理本身不被改写；GPU 空闲后整帧原子替换。
/// 中间帧不存在「旧+新区域混合」或半清空扫描带。
#[test]
fn zoom_while_gpu_busy_shows_only_old_stretched_then_atomic_new_frame() {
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
        base,
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    let _ = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        23,
        23,
        true,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let old_raw = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let mut zoomed = base;
    zoomed.pixels_per_tick = 3.0;
    let old_display = state
        .front
        .as_ref()
        .expect("初始前缓冲")
        .active_horizontal_display(&zoomed, viewport)
        .expect("旧画布应可拉伸显示");
    let (old_expected, old_uncovered) =
        sample_horizontal_display(&old_display, &zoomed, viewport, &old_raw);
    assert_eq!(old_uncovered, 0);
    let new_expected = render_full_reference(&wgpu_state, &mut renderer, viewport, &zoomed);

    // 模拟 GPU 仍忙（上一提交在途）：缩放帧必须只显示旧画面拉伸。
    let fake_done = std::sync::Arc::new(AtomicBool::new(false));
    state.in_flight = Some(InFlight {
        done: std::sync::Arc::clone(&fake_done),
        done_at: std::sync::Arc::new(std::sync::Mutex::new(None)),
        started: std::time::Instant::now(),
        chunks: 1,
        update_budget: false,
        timing_id: None,
        waited_frames: 0,
    });
    let out = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &zoomed,
        viewport,
        23,
        23,
        true,
    );
    let PaintPlan::Horizontal(display) = &out.paint else {
        panic!("GPU 忙时应只显示旧画面拉伸: {:?}", out.paint);
    };
    let raw = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let (shown, uncovered) = sample_horizontal_display(display, &zoomed, viewport, &raw);
    assert_eq!(uncovered, 0, "拉伸显示不得出现空洞");
    assert_eq!(shown, old_expected, "GPU 忙时必须完整保留旧画面拉伸");
    assert_eq!(raw, old_raw, "GPU 忙时不得改写纹理像素");
    assert!(out.repaint, "仍待缩放时必须请求下一帧继续");

    // 提交完成（GPU 空闲）后：整帧原子重绘一次完成，像素精确等于新参考。
    state.in_flight = None;
    fake_done.store(true, std::sync::atomic::Ordering::Release);
    let updates_before = state.perf_snapshot().texture_updates;
    let out = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &zoomed,
        viewport,
        23,
        23,
        true,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(matches!(out.paint, PaintPlan::Preview(_)));
    assert_eq!(
        state.perf_snapshot().texture_updates - updates_before,
        1,
        "缩放应一次整帧提交完成"
    );
    let raw = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    assert_eq!(raw, new_expected, "整帧缩放后纹理应与完整绘制逐像素一致");
}

/// 连续缩放的视图每帧变化且整帧超出预算时，必须保留旧画布拉伸预览而不逐帧
/// 提交整帧；视图停稳后再进入预算内渐近补全并最终逐像素收敛到完整绘制。
#[test]
fn moving_zoom_over_budget_defers_then_converges_after_settle() {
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
    let _ = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        9,
        9,
        true,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(state.horizontal().is_some(), "初始整帧应建立横向画布");
    state.in_flight = None;
    // 再走一帧同视图，建立上一帧请求场景（首帧 target generation 变化会重置快照）。
    let _ = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        9,
        9,
        true,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    state.in_flight = None;
    // 模拟实测每 chunk 远大于帧预算：3 个可见 chunk 的整帧也放不进 1 chunk 预算。
    state.record_gpu_ms_per_chunk(20.0, 1);

    let mut zoomed = base;
    zoomed.pixels_per_tick = 3.0;
    let updates_before = state.perf_snapshot().texture_updates;
    let out = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &zoomed,
        viewport,
        9,
        9,
        true,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(
        matches!(out.paint, PaintPlan::Horizontal(_)),
        "连续缩放首帧应保留旧画面拉伸预览: {:?}",
        out.paint
    );
    assert!(
        state.horizontal().is_some() && state.in_flight.is_none(),
        "超预算缩放移动中不应清空画布或提交整帧"
    );
    assert_eq!(state.perf_snapshot().texture_updates, updates_before);
    assert!(out.repaint, "仍需继续请求后续帧");

    // 同一缩放视图再次到来（停稳）：转入预算内渐近补全，而不是因旧画布
    // 预览把 front.scene 记成当前视口就误判已最新。
    let out = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &zoomed,
        viewport,
        9,
        9,
        true,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(
        state.horizontal().is_none(),
        "停稳后应退出旧比例横向画布进入补全"
    );
    assert!(
        state.detail().is_some() || matches!(out.paint, PaintPlan::Preview(_)),
        "停稳后应启动预算内渐进补全或已完成收敛: {:?}",
        out.paint
    );
    assert!(
        state.perf_snapshot().texture_updates > updates_before,
        "停稳后必须实际提交补全工作"
    );

    for _ in 0..12 {
        let _ = run_progressive_frame_sig(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &zoomed,
            viewport,
            9,
            9,
            true,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
    let out = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &zoomed,
        viewport,
        9,
        9,
        true,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let raw = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &zoomed);
    let (mismatches, _) =
        compare_plan_with_reference(&out.paint, &zoomed, viewport, &raw, &reference);
    assert_eq!(mismatches, 0, "停稳渐进补全最终应与完整绘制逐像素一致");
}
