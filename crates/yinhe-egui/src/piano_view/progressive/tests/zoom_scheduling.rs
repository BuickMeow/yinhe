use super::low_load::{
    LowLoadFixture, LowLoadScene, compare_plan_with_reference, low_load_fixture,
};
use super::*;

/// 预算锁定时单帧应对多段横向切片/多条音高带合批提交，不再受键盘宽度或
/// 固定“每帧一条”限制；最终像素与完整绘制一致。
#[test]
fn forced_budget_batches_multi_slices_and_bands_in_one_submission() {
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
    assert!(state.horizontal.is_some());
    // 锁定较大 chunk 预算：不允许走整帧快速路径，但足够把多切片/多带合进一次提交。
    state.force_chunk_budget(256);
    let sx = f64::from(viewport.0) / f64::from(base.width);
    let kb_phys = physical_keyboard_px(&base, viewport);

    // 横移 320px（> 3 个键盘宽度）应在一次提交/一帧内完成。
    let mut shifted = base;
    let shift_px = 320.0f64;
    shifted.scroll_x += (shift_px / sx) as f32;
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

    // 缩放同样在锁定预算的一次提交内替换完全部音高带。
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
    assert!(
        state.horizontal_zoom_test_bands().is_none(),
        "预算允许时全部音高带应在一次提交内替换完"
    );
    assert_eq!(
        state.perf_snapshot().texture_updates - zoom_updates_before,
        1,
        "多音高带应合并在一次提交"
    );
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
    assert_eq!(mismatches, 0, "多音高带合批后像素应与完整绘制一致");
}

/// 连续缩放期间视口每帧都变化：各音高带都必须得到更新机会，不能反复重绘
/// 第一条而过期区域长期饥饿；停止后收敛到最新视口且逐像素一致。
#[test]
fn continuous_zoom_rotates_bands_without_starvation_and_converges() {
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
    assert!(state.horizontal.is_some());
    state.force_chunk_budget(4);
    let mut ppu = 2.0f32;
    let mut seen = std::collections::HashSet::new();
    let mut total_bands = None;
    for step in 0..24u32 {
        // 连续缩放：每一帧倍率都变化，使已写带立即过期。
        ppu *= if step % 2 == 0 { 1.03 } else { 0.985 };
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let mut u = base;
        u.pixels_per_tick = ppu;
        let _ = run_progressive_frame_sig(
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
        if let Some(bands) = state.horizontal_zoom_test_bands() {
            total_bands = Some(bands.len());
            assert!(!bands.is_empty());
            for (i, band) in bands.iter().enumerate() {
                if band.2 {
                    seen.insert(i);
                }
            }
        }
    }
    let bands_n = total_bands.expect("连续缩放过程中应处于音高带替换状态");
    assert!(
        seen.len() == bands_n,
        "连续缩放期间不应饥饿：仅更新了 {}/{} 条音高带: {seen:?}",
        seen.len(),
        bands_n
    );

    // 停止缩放：继续等待直至收敛到最新倍率。
    let mut u = base;
    u.pixels_per_tick = ppu;
    let mut final_out = None;
    for _ in 0..400 {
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
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        if state.horizontal_zoom_test_bands().is_none() {
            final_out = Some(out);
            break;
        }
    }
    let out = final_out.expect("停止缩放后应收敛完成");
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

/// 最后一条音高带自身超预算时，即使其首批已写入，也不能提前退出缩放状态；
/// 必须继续补完该带，最终画面逐像素完整。
#[test]
fn last_band_over_budget_does_not_complete_early() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some(wgpu_state) = headless_render_state() else {
        return;
    };
    let mut renderer = yinhe_wgpu::InstanceRenderer::new(
        wgpu_state.device.clone(),
        wgpu_state.queue.clone(),
        wgpu_state.target_format,
    );
    if !renderer.supports_progressive_batches() {
        return;
    }
    renderer.begin_streaming_cull_upload();
    // 最低可见音高行（屏幕最下方/最后一条音高带）放入远超单帧预算的音符，
    // 其他行留空；模拟“最后一带首批写入但尚未补完”的回归场景。
    let bottom_key = 46u8;
    let notes: Vec<yinhe_wgpu::NoteInstance> = (0..700u32)
        .map(|i| yinhe_wgpu::NoteInstance {
            start_tick: i,
            end_tick: i + 1,
            packed: yinhe_wgpu::NoteInstance::pack(bottom_key, 0, 100),
        })
        .collect();
    assert!(renderer.stream_upload_key_raw(bottom_key, &notes, 1));
    renderer.upload_track_colors(&[[0.8, 0.2, 0.2, 1.0]]);
    renderer.upload_track_mask(&[true]);
    renderer.upload_track_selected(&std::collections::HashSet::new());
    renderer.upload_selection(&yinhe_wgpu::build_selection_uniform(
        &yinhe_core::Selection::default(),
    ));
    renderer.ensure_layers(1);
    renderer.upload_note_layer(0, 0, |_| {});
    let mut render_ctx = crate::render_context::RenderContext::from_render_state(
        std::sync::Arc::clone(&wgpu_state),
        viewport.0,
        viewport.1,
    );
    let mut base = uniforms(0, 0.1, 0.0, 620.0, 10.0, 0);
    base.height = 200.0;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    let _ = run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(state.horizontal.is_some(), "初始帧应建立横向单纹理状态");
    state.force_chunk_budget(1);

    let mut zoomed = base;
    zoomed.pixels_per_tick = 0.2;
    let mut saw_all_written_while_pending = false;
    let mut completed = false;
    for frame in 0..200 {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let out = run_progressive_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &zoomed,
            viewport,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        if let Some(bands) = state.horizontal_zoom_test_bands() {
            assert!(bands.len() >= 2, "应有多个音高带以覆盖“最后一带”场景");
            if bands.iter().all(|b| b.2) {
                // 全部带都标记 Written，但最后一带仍未完成：不得提前结束。
                assert!(
                    matches!(out.paint, PaintPlan::HorizontalPieces(_)),
                    "第 {frame} 帧首批写入后仍有未完成带，应继续显示过渡片段"
                );
                saw_all_written_while_pending = true;
            }
        } else if state.horizontal_zoom.is_none() {
            completed = true;
            assert!(
                matches!(out.paint, PaintPlan::Horizontal(_) | PaintPlan::Preview(_)),
                "全部带补完后应恢复精确横向显示"
            );
            break;
        }
    }
    assert!(completed, "缩放最终应完成");
    assert!(
        saw_all_written_while_pending,
        "回归场景应命中：所有带已写入但最后一带仍有未完成批次"
    );
    let raw = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &zoomed);
    let sx = f64::from(viewport.0) / f64::from(zoomed.width);
    let px0 = (f64::from(zoomed.keyboard_width) * sx).ceil() as u32;
    let mut mismatches = 0usize;
    for py in 0..viewport.1 {
        for px in px0..viewport.0 {
            let idx = (py * viewport.0 + px) as usize;
            if raw[idx] != reference[idx] {
                mismatches += 1;
            }
        }
    }
    assert_eq!(mismatches, 0, "最后一带超预算补完后应与完整绘制逐像素一致");
}

/// 连续缩放时已开始的音高带批次必须按锚定快照继续推进，不能因视口每帧
/// 变化而取消并反复重启。
#[test]
fn continuous_zoom_keeps_started_band_pending_anchored() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some(fx) = single_texture_fixture(viewport) else {
        return;
    };
    let SingleTextureFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
    } = fx;
    let device = wgpu_state.device.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    let _ = run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(state.horizontal.is_some());
    state.force_chunk_budget(1);

    let mut ppu = 0.15f32;
    let mut anchored_ppu: Option<f32> = None;
    let mut anchored_survived_view_change = false;
    for step in 0..40 {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        ppu *= if step % 2 == 0 { 1.01 } else { 0.995 };
        let mut u = base;
        u.pixels_per_tick = ppu;
        let _ = run_progressive_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &u,
            viewport,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        if let Some((_band, pending_ppu, remaining)) = state.horizontal_zoom_test_pending_ppu() {
            match anchored_ppu {
                None => {
                    assert!(
                        (pending_ppu - ppu).abs() < 1e-6,
                        "新开始的密集带应使用当前快照: pending={pending_ppu} current={ppu}"
                    );
                    assert!(remaining > 0, "该密集带本帧应尚未完成，留下跨帧 pending");
                    anchored_ppu = Some(pending_ppu);
                }
                Some(anchor) => {
                    if pending_ppu == anchor {
                        assert!((ppu - anchor).abs() > 1e-6, "测试应每隔一帧改变视口倍率");
                        anchored_survived_view_change = true;
                        break;
                    }
                    panic!(
                        "已开始音高带批次被视口变化替换/重启: anchor={anchor} pending={pending_ppu} current={ppu}"
                    );
                }
            }
        } else if anchored_ppu.is_some() {
            panic!("已开始的密集带批次在完成前丢失 pending");
        }
    }
    assert!(
        anchored_survived_view_change,
        "应观察到锚定快照的 pending 跨视口变化继续推进"
    );
}
