use super::super::*;
use super::*;

// ── 低负载刷新积极性 / 多任务合批 / 连续缩放公平性回归 ──

#[derive(Clone, Copy, Debug)]
pub(super) enum LowLoadScene {
    Empty,
    Sparse100,
    Dense10k,
}

pub(super) struct LowLoadFixture {
    pub(super) wgpu_state: std::sync::Arc<eframe::egui_wgpu::RenderState>,
    pub(super) renderer: yinhe_wgpu::InstanceRenderer,
    pub(super) render_ctx: crate::render_context::RenderContext,
    pub(super) base: Uniforms,
}

pub(super) fn low_load_fixture(
    viewport: (u32, u32),
    scene: LowLoadScene,
    keyboard_width: f32,
) -> Option<LowLoadFixture> {
    use yinhe_wgpu::{InstanceRenderer, NoteInstance};
    let wgpu_state = headless_render_state()?;
    let mut renderer = InstanceRenderer::new(
        wgpu_state.device.clone(),
        wgpu_state.queue.clone(),
        wgpu_state.target_format,
    );
    if !renderer.supports_progressive_batches() {
        return None;
    }
    renderer.begin_streaming_cull_upload();
    match scene {
        LowLoadScene::Empty => {}
        LowLoadScene::Sparse100 | LowLoadScene::Dense10k => {
            let mut per_key: [Vec<NoteInstance>; 128] = std::array::from_fn(|_| Vec::new());
            if matches!(scene, LowLoadScene::Sparse100) {
                for i in 0..100u32 {
                    let key = 48 + (i % 16) as u8;
                    let start = 50 + i * 19;
                    per_key[key as usize].push(NoteInstance {
                        start_tick: start,
                        end_tick: start + 7,
                        packed: NoteInstance::pack(key, 0, 70 + (i % 40) as u8),
                    });
                }
            } else {
                for k in 0..16u8 {
                    let key = 48 + k;
                    for i in 0..625u32 {
                        let start = 20 + i * 3 + u32::from(k);
                        per_key[key as usize].push(NoteInstance {
                            start_tick: start,
                            end_tick: start + 2,
                            packed: NoteInstance::pack(
                                key,
                                0,
                                55 + ((i + u32::from(k)) % 80) as u8,
                            ),
                        });
                    }
                }
            }
            for key in 48..64u8 {
                let mut notes = std::mem::take(&mut per_key[key as usize]);
                if notes.is_empty() {
                    continue;
                }
                notes.sort_by_key(|n| n.start_tick);
                assert!(renderer.stream_upload_key_raw(key, &notes, 1));
            }
        }
    }
    renderer.upload_track_colors(&[
        [0.85, 0.25, 0.2, 1.0],
        [0.25, 0.75, 0.35, 1.0],
        [0.3, 0.45, 0.9, 1.0],
    ]);
    renderer.upload_track_mask(&[true, true, true]);
    renderer.upload_track_selected(&std::collections::HashSet::new());
    renderer.upload_selection(&yinhe_wgpu::build_selection_uniform(
        &yinhe_core::Selection::default(),
    ));
    renderer.ensure_layers(1);
    renderer.upload_note_layer(0, 0, |_| {});
    let render_ctx = crate::render_context::RenderContext::from_render_state(
        std::sync::Arc::clone(&wgpu_state),
        viewport.0,
        viewport.1,
    );
    let mut base = uniforms(0, 2.0, 800.0, 620.0, 10.0, 0);
    // 与测试视口同宽（sx=1），物理像素平移量保持整数，便于逐像素比对。
    base.width = viewport.0 as f32;
    base.keyboard_width = keyboard_width;
    Some(LowLoadFixture {
        wgpu_state,
        renderer,
        render_ctx,
        base,
    })
}

/// 采样绘制计划给出的最终显示像素并与完整绘制参考比较。
pub(super) fn compare_plan_with_reference(
    paint: &PaintPlan,
    uniforms: &Uniforms,
    viewport: (u32, u32),
    raw: &[[u8; 4]],
    reference: &[[u8; 4]],
) -> (usize, usize) {
    let sx = f64::from(viewport.0) / f64::from(uniforms.width);
    let px0 = (f64::from(uniforms.keyboard_width) * sx).ceil() as u32;
    let sampled = match paint {
        PaintPlan::Preview(_) => raw.to_vec(),
        PaintPlan::Horizontal(display) => {
            let (s, uncovered) = sample_horizontal_display(display, uniforms, viewport, raw);
            assert_eq!(uncovered, 0, "横向循环合成不应出现未覆盖内容像素");
            s
        }
        PaintPlan::HorizontalPieces(pieces) => {
            let (s, uncovered) = sample_normalized_pieces(pieces, uniforms, viewport, raw);
            assert_eq!(uncovered, 0, "缩放过渡合成不应出现未覆盖内容像素");
            s
        }
        other => panic!("低负载画面不应回退到 {other:?}"),
    };
    let mut mismatches = 0usize;
    for py in 0..viewport.1 {
        for px in px0..viewport.0 {
            let idx = (py * viewport.0 + px) as usize;
            if sampled[idx] != reference[idx] {
                mismatches += 1;
            }
        }
    }
    (mismatches, px0 as usize)
}

/// 低负载：空工程 / 100 音符 / 1 万音符在 120/600/1200px 横移、连续缩放、
/// 快速反向下都应一次渲染调度完成，不能按音高带/切片跨帧延迟。
#[test]
fn low_load_pan_zoom_and_reverse_finish_in_one_schedule() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (1400u32, 200u32);
    for scene in [
        LowLoadScene::Empty,
        LowLoadScene::Sparse100,
        LowLoadScene::Dense10k,
    ] {
        let Some(fx) = low_load_fixture(viewport, scene, 60.0) else {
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
            31,
            31,
            false,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        assert!(state.front.is_some(), "{scene:?} 初始帧应建立前缓冲");
        state.force_full_gpu_estimate_fast();
        let sx = f64::from(viewport.0) / f64::from(base.width);
        let kb_phys = physical_keyboard_px(&base, viewport);
        let mut max_frames = 0usize;
        let mut latency_ms_sum = 0.0f64;
        let mut cases = 0usize;
        let run_case = |state: &mut ProgressiveState,
                        renderer: &mut yinhe_wgpu::InstanceRenderer,
                        render_ctx: &mut crate::render_context::RenderContext,
                        budget: &mut SharedFrameBudget,
                        uniforms: &Uniforms,
                        label: &str|
         -> (usize, Option<usize>, f64) {
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            let started = std::time::Instant::now();
            let out = run_progressive_frame_sig(
                state, renderer, render_ctx, budget, uniforms, viewport, 31, 31, false,
            );
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            let latency_ms = started.elapsed().as_secs_f64() * 1000.0;
            let mut frames = 1usize;
            let raw = read_rgba(
                &device,
                &queue,
                render_ctx.front_texture(),
                viewport.0,
                viewport.1,
            );
            let reference = render_full_reference(&wgpu_state, renderer, viewport, uniforms);
            let (mismatches, _) =
                compare_plan_with_reference(&out.paint, uniforms, viewport, &raw, &reference);
            if mismatches > 0 {
                eprintln!(
                    "[low-load-mismatch] scene={scene:?} label={label} ppu={} scroll_x={} paint={} horizontal={:?} zoom={:?} mismatches={mismatches}",
                    uniforms.pixels_per_tick,
                    uniforms.scroll_x,
                    match &out.paint {
                        PaintPlan::Preview(_) => "Preview",
                        PaintPlan::Horizontal(_) => "Horizontal",
                        PaintPlan::HorizontalPieces(_) => "HorizontalPieces",
                        PaintPlan::LegacyDraw => "Legacy",
                        PaintPlan::Blank => "Blank",
                    },
                    state.horizontal_test_status(),
                    state.horizontal_zoom_test_bands(),
                );
            }
            assert_eq!(
                mismatches, 0,
                "{scene:?} {label}: 画面应与完整绘制逐像素一致"
            );
            // 若同一帧结束时仍处于横向增量过渡，确认已瞄准当前视口且无待补切片。
            if let Some((covered, pending)) = state.horizontal_test_status()
                && let Some(target) = state.horizontal_test_shift_floor(uniforms, viewport)
                && matches!(out.paint, PaintPlan::Horizontal(_))
            {
                frames = frames.max(usize::from(covered != target || pending));
            }
            if label == "zoom" {
                assert!(
                    matches!(out.paint, PaintPlan::Preview(_)),
                    "{scene:?} 低负载缩放必须直接整帧精确绘制，不能创建音高带分区替换"
                );
            }
            if state.horizontal_zoom.is_some() {
                frames += 1;
            }
            (frames, Some(kb_phys as usize), latency_ms)
        };

        // 累计横移 120 / 600 / 1200px（单次输入一帧内完成）。
        for target_px in [120.0f64, 600.0, 1200.0] {
            let mut u = base;
            u.scroll_x += (target_px / sx) as f32;
            let (frames, _, latency) = run_case(
                &mut state,
                &mut renderer,
                &mut render_ctx,
                &mut budget,
                &u,
                "pan",
            );
            assert_eq!(
                frames, 1,
                "{scene:?} 横移 {target_px}px 不应跨帧等待，实际 frames={frames}"
            );
            max_frames = max_frames.max(frames);
            latency_ms_sum += latency;
            cases += 1;
        }
        assert!(state.horizontal_zoom.is_none());

        // 连续缩放：每一步都应直接整帧精确绘制，不创建音高带。
        let mut zoom_u = base;
        for (idx, factor) in [1.05f32, 1.10, 0.95, 1.20, 1.35, 1.10]
            .into_iter()
            .enumerate()
        {
            zoom_u.pixels_per_tick = 2.0 * factor;
            let (frames, _, latency) = run_case(
                &mut state,
                &mut renderer,
                &mut render_ctx,
                &mut budget,
                &zoom_u,
                "zoom",
            );
            assert_eq!(
                frames, 1,
                "{scene:?} 连续缩放第 {idx} 步不应跨帧等待，实际 frames={frames}"
            );
            assert!(
                state.horizontal_zoom.is_none(),
                "{scene:?} 低负载缩放不应创建音高带状态"
            );
            max_frames = max_frames.max(frames);
            latency_ms_sum += latency;
            cases += 1;
        }

        // 快速反向：向右 600px 后下一帧立即向左 1200px（相对基准 -600px）。
        let mut right = base;
        right.scroll_x += (600.0 / sx) as f32;
        let (rf, _, rl) = run_case(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &right,
            "reverse-right",
        );
        assert_eq!(rf, 1, "{scene:?} 快速反向首帧不应跨帧等待");
        let mut left = base;
        left.scroll_x -= (600.0 / sx) as f32;
        let (lf, _, ll) = run_case(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &left,
            "reverse-left",
        );
        assert_eq!(lf, 1, "{scene:?} 快速反向次帧不应跨帧等待");
        max_frames = max_frames.max(rf).max(lf);
        latency_ms_sum += rl + ll;
        cases += 2;

        eprintln!(
            "[low-load] scene={scene:?} cases={cases} max_frames={max_frames} avg_latency_ms={:.2}",
            latency_ms_sum / cases as f64
        );
    }
}

/// 改变键盘宽度不应改变一帧内可完成的横向平移量（不再由 kb_phys 限制吞吐）。
#[test]
fn keyboard_width_does_not_cap_pan_throughput() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (1400u32, 200u32);
    let shift_px = 480.0f64;
    let mut results = Vec::new();
    for kb_width in [20.0f32, 60.0, 140.0] {
        let Some(fx) = low_load_fixture(viewport, LowLoadScene::Sparse100, kb_width) else {
            return;
        };
        let LowLoadFixture {
            wgpu_state,
            mut renderer,
            mut render_ctx,
            base,
        } = fx;
        let device = wgpu_state.device.clone();
        let mut state = ProgressiveState::default();
        let mut budget = SharedFrameBudget::default();
        let _ = run_progressive_frame_sig(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
            viewport,
            43,
            43,
            false,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        // 预算足够覆盖所有切片（仍强制不走整帧路径），验证 kb 宽度不造成帧数差异。
        state.force_chunk_budget(4096);
        let sx = f64::from(viewport.0) / f64::from(base.width);
        let mut shifted = base;
        shifted.scroll_x += (shift_px / sx) as f32;
        let target = state
            .horizontal_test_shift_floor(&shifted, viewport)
            .expect("横向锚点");
        let kb_phys = physical_keyboard_px(&base, viewport);
        let out = run_progressive_frame_sig(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &shifted,
            viewport,
            43,
            43,
            false,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let (covered, pending) = state.horizontal_test_status().expect("横向状态");
        assert_eq!(covered, target, "kb={kb_width}: 应一帧追平目标");
        assert!(!pending);
        assert!(
            (covered as f64) > kb_phys as f64,
            "kb={kb_width}: 一帧推进量不应受键盘宽度 {kb_phys}px 限制"
        );
        let raw = read_rgba(
            &device,
            &wgpu_state.queue,
            render_ctx.front_texture(),
            viewport.0,
            viewport.1,
        );
        let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &shifted);
        let (mismatches, _) =
            compare_plan_with_reference(&out.paint, &shifted, viewport, &raw, &reference);
        assert_eq!(mismatches, 0, "kb={kb_width}: 像素应与完整绘制一致");
        results.push((kb_phys, covered));
    }
    // 三个键盘宽度下覆盖量都应等于目标（即不受 kb 限制）。
    let first = results[0].1;
    assert!(results.iter().all(|(_, covered)| *covered == first));
}

/// 单次局部更新放不进预算、但整帧预测在预算内时，必须直接整帧绘制完成，
/// 不能强制退化为逐切片跨帧增量。
#[test]
fn low_load_pan_uses_full_frame_when_local_cannot_finish_in_one_submit() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (1400u32, 200u32);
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
    let _ = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        47,
        47,
        false,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    // 完成初始在途并消费掉时间戳反馈，再固定“整帧快、局部预算极小”的环境。
    let _ = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        47,
        47,
        false,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    state.force_full_gpu_estimate_fast();
    state.budget.on_gpu_batch_time(1000, 100_000.0);
    assert_eq!(state.budget_chunks(), 1, "测试应把单帧 chunk 预算压到 1");

    let sx = f64::from(viewport.0) / f64::from(base.width);
    let mut shifted = base;
    shifted.scroll_x += (120.0 / sx) as f32;
    let out = run_progressive_frame_sig(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &shifted,
        viewport,
        47,
        47,
        false,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(
        matches!(out.paint, PaintPlan::Preview(_)),
        "局部更新无法一次提交完成且整帧在预算内时应直接整帧绘制: {:?}",
        out.paint
    );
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
    assert_eq!(mismatches, 0, "整帧快速路径应与完整绘制逐像素一致");
}
