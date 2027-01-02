//! 普通音符增量编辑的局部矩形重绘回归。

use super::*;

#[allow(clippy::too_many_arguments)]
fn custom_frame(
    state: &mut ProgressiveState,
    renderer: &mut yinhe_wgpu::InstanceRenderer,
    render_ctx: &mut crate::render_context::RenderContext,
    budget: &mut crate::paint_budget::SharedFrameBudget,
    uniforms: &Uniforms,
    viewport: (u32, u32),
    previous_sig: u64,
    data_sig: u64,
    style_sig: u64,
    dirty: Option<&[super::super::DirtyKeyRange]>,
) -> FrameOutput {
    budget.begin_frame();
    renderer.upload_uniforms(*uniforms);
    let _ = previous_sig;
    state.frame(FrameRequest {
        render_ctx,
        renderer,
        uniforms,
        version: ContentVersion::new(data_sig, style_sig),
        doc_id: 1,
        dirty_ranges: dirty,
        style_dirty_ranges: dirty,
        requested_physical: viewport,
        lod_enabled: false,
        selected_has_notes: true,
    })
}

fn rich_key_notes(idx: usize) -> Vec<yinhe_wgpu::NoteInstance> {
    let key = (48 + idx * 4) as u8;
    let mut notes = Vec::new();
    notes.push(yinhe_wgpu::NoteInstance {
        start_tick: 0,
        end_tick: 900,
        packed: yinhe_wgpu::NoteInstance::pack(key, 0, 84),
    });
    let mut t = 11 + idx as u32 * 7;
    while t < 850 {
        let len = if (t / 31).is_multiple_of(3) {
            1
        } else {
            9 + (t % 7)
        };
        let track = ((t / 31) % 3) as u16;
        notes.push(yinhe_wgpu::NoteInstance {
            start_tick: t,
            end_tick: t + len,
            packed: yinhe_wgpu::NoteInstance::pack(key, track, 40 + (t % 80) as u8),
        });
        t += 31;
    }
    notes.sort_by_key(|n| n.start_tick);
    notes
}

fn key48_notes() -> Vec<yinhe_wgpu::NoteInstance> {
    rich_key_notes(0)
}

#[test]
fn cross_key_move_and_delete_redraws_dirty_rects_exactly() {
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
    state.force_chunk_budget(4096);
    for _ in 0..3 {
        let _ = custom_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
            viewport,
            11,
            11,
            11,
            None,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
    // 从 key48 删除一个可见音符（清掉旧像素），在 key52 新增一个音符。
    let mut old_notes = key48_notes();
    let removed_start = old_notes
        .iter()
        .copied()
        .find(|n| n.start_tick == 166)
        .map(|n| n.start_tick)
        .expect("fixture note at 166");
    old_notes.retain(|n| n.start_tick != removed_start);
    let mut new_notes = rich_key_notes(1);
    new_notes.push(yinhe_wgpu::NoteInstance {
        start_tick: 150,
        end_tick: 190,
        packed: yinhe_wgpu::NoteInstance::pack(52, 0, 120),
    });
    new_notes.sort_by_key(|n| n.start_tick);
    assert!(renderer.try_incremental_key_upload(48, &old_notes, 2));
    assert!(renderer.try_incremental_key_upload(52, &new_notes, 2));

    let dirty = [
        super::super::DirtyKeyRange {
            key: 48,
            tick_lo: 166,
            tick_hi: 180,
        },
        super::super::DirtyKeyRange {
            key: 52,
            tick_lo: 150,
            tick_hi: 190,
        },
    ];
    let out = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        12,
        12,
        11,
        Some(&dirty),
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let (refreshes, rects, _, skipped) = state.partial_refresh_stats();
    assert_eq!(skipped, 0);
    assert_eq!(refreshes, 1);
    assert_eq!(rects, 2, "跨 key 删除+新增应产生两个局部矩形");
    assert!(matches!(
        out.paint,
        PaintPlan::Preview(_) | PaintPlan::Horizontal(_)
    ));
    let partial = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &base);
    assert_eq!(
        partial, reference,
        "跨 key 局部刷新必须与完整重绘逐像素一致"
    );
}

#[test]
fn note_edit_redraws_only_dirty_rect_and_matches_full_render() {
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
    state.force_chunk_budget(4096);
    for _ in 0..3 {
        let _ = custom_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
            viewport,
            11,
            11,
            11,
            None,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
    assert!(state.horizontal().is_some(), "初始整帧后应建立横向画布");
    let full_redraws_before = state.perf_snapshot().full_redraws;
    let updates_before = state.perf_snapshot().texture_updates;

    // 在可见位置新增一个音符，并像编辑增量上传一样替换 GPU key 48。
    let mut notes = key48_notes();
    notes.push(yinhe_wgpu::NoteInstance {
        start_tick: 150,
        end_tick: 190,
        packed: yinhe_wgpu::NoteInstance::pack(48, 0, 110),
    });
    notes.sort_by_key(|n| n.start_tick);
    assert!(renderer.try_incremental_key_upload(48, &notes, 2));

    let dirty = [super::super::DirtyKeyRange {
        key: 48,
        tick_lo: 150,
        tick_hi: 190,
    }];
    let out = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        12,
        12,
        11,
        Some(&dirty),
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let (refreshes, rects, _chunks, skipped) = state.partial_refresh_stats();
    assert_eq!(skipped, 0, "单音符编辑应走局部矩形路径");
    assert_eq!(refreshes, 1);
    assert_eq!(rects, 1, "一个 key 的连续区间应只产生一个局部矩形");
    assert_eq!(
        state.perf_snapshot().full_redraws,
        full_redraws_before,
        "局部刷新不得触发整帧重绘"
    );
    assert_eq!(
        state.perf_snapshot().texture_updates,
        updates_before + 1,
        "局部刷新应只增加一次纹理更新"
    );
    assert!(
        matches!(out.paint, PaintPlan::Preview(_) | PaintPlan::Horizontal(_)),
        "局部刷新后应直接显示当前纹理，实际 {:?}",
        out.paint
    );

    let partial_pixels = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &base);
    assert_eq!(
        partial_pixels, reference,
        "局部矩形重绘后的纹理必须与完整重绘逐像素一致"
    );
}

#[test]
fn offscreen_note_edit_keeps_texture_and_skips_gpu_work() {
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
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    state.force_chunk_budget(4096);
    for _ in 0..3 {
        let _ = custom_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
            viewport,
            11,
            11,
            11,
            None,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
    let before = read_rgba(
        &device,
        &wgpu_state.queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    // key 0 不在当前纵向可见范围（约 5..65）：即使该 key 的修订变化，
    // 旧画面仍然有效，不应提交 GPU 工作或整帧重绘。
    let updates_before = state.perf_snapshot().texture_updates;
    let full_redraws_before = state.perf_snapshot().full_redraws;
    let dirty = [super::super::DirtyKeyRange {
        key: 0,
        tick_lo: 100,
        tick_hi: 200,
    }];
    let _ = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        13,
        13,
        11,
        Some(&dirty),
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let (refreshes, rects, _chunks, skipped) = state.partial_refresh_stats();
    assert_eq!(skipped, 0);
    assert_eq!(refreshes, 1);
    assert_eq!(rects, 0, "屏外编辑不应产生任何矩形 GPU 重绘");
    assert_eq!(
        state.perf_snapshot().texture_updates,
        updates_before,
        "屏外编辑不应更新纹理"
    );
    assert_eq!(
        state.perf_snapshot().full_redraws,
        full_redraws_before,
        "屏外编辑不应触发整帧重绘"
    );
    let after = read_rgba(
        &device,
        &wgpu_state.queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    assert_eq!(before, after, "屏外编辑不得改变当前纹理像素");
}

/// 数据变化超出单帧预算时保留旧前缓冲作重投影预览并隐藏渐进重建；
/// 文档切换则必须丢弃旧文档预览，不得把上一文档画面贴到新文档。
#[test]
fn data_change_keeps_stale_preview_but_doc_switch_discards_it() {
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
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    for _ in 0..3 {
        let _ = custom_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
            viewport,
            11,
            11,
            11,
            None,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
    let old_front_sig = state.front.as_ref().expect("初始前缓冲").version.data;
    state.force_chunk_budget(1);
    let out = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        20,
        20,
        11,
        None,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(
        matches!(out.paint, PaintPlan::Preview(_) | PaintPlan::Horizontal(_)),
        "数据变化超预算时应继续显示旧画面预览，实际 {:?}",
        out.paint
    );
    let detail = state.detail().expect("应启动隐藏渐进重建");
    assert!(!detail.visible, "旧画面可预览时必须在后缓冲隐藏重建");
    assert_eq!(
        state.front.as_ref().expect("保留旧前缓冲").version.data,
        old_front_sig,
        "交换前的前缓冲仍是旧数据版本"
    );

    // 等待隐藏重建完成并交换到新数据版本。
    let mut swapped = false;
    for _ in 0..5000 {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let _ = custom_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
            viewport,
            20,
            20,
            11,
            None,
        );
        if state
            .front
            .as_ref()
            .is_some_and(|f| f.version == ContentVersion::new(20, 11))
        {
            swapped = true;
            break;
        }
    }
    assert!(swapped, "隐藏渐进应在有限帧内交换到新数据版本");

    // 文档切换：即使视口/数据指纹之外没有其他差异，也必须丢弃旧前缓冲，
    // 直接进入新文档的新绘制（不得复用隐藏预览）。
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let out = {
        budget.begin_frame();
        renderer.upload_uniforms(base);
        state.frame(FrameRequest {
            render_ctx: &mut render_ctx,
            renderer: &mut renderer,
            uniforms: &base,
            version: ContentVersion::new(30, 11),
            doc_id: 2,
            dirty_ranges: None,
            style_dirty_ranges: None,
            requested_physical: viewport,
            lod_enabled: false,
            selected_has_notes: true,
        })
    };
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(
        state.detail().is_some_and(|d| d.visible),
        "文档切换后应在可见前缓冲重建，不能隐藏复用旧文档画面"
    );
    assert!(
        !matches!(out.paint, PaintPlan::Horizontal(_)),
        "文档切换不得继续使用上一文档的横向画布"
    );
}

/// 横向画布建立/失效的结构化原因计数：非 Raw 建立被拒可定位；样式变化
/// 令横向画布失效时计入样式原因而不是笼统丢弃。
#[test]
fn horizontal_diag_records_seed_reject_and_style_invalidation() {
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
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    for _ in 0..3 {
        let _ = custom_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
            viewport,
            11,
            11,
            11,
            None,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
    let (ok, _rejects, _invalidations) = state.horizontal_diag_stats();
    assert!(ok >= 1, "Raw 整帧后应成功建立横向画布");

    state.force_chunk_budget(1);
    let _ = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        12,
        11,
        12,
        None,
    );
    let (_, _, invalidations) = state.horizontal_diag_stats();
    assert!(
        invalidations[super::super::horizontal::InvalidateReason::Style as usize] >= 1,
        "仅样式变化失效应计入 Style 原因，实际 {invalidations:?}"
    );

    // Partial 未完成质量不允许建立横向画布，原因计入 PartialQuality。
    let mut fresh = ProgressiveState {
        front: Some(DisplayedFrame {
            version: ContentVersion::new(2, 2),
            scene: ViewParams::from_uniforms(&base),
            quality: RenderedQuality::Partial,
            uv_max: (1.0, 1.0),
            doc_id: 1,
            target_generation: 1,
            horizontal: None,
        }),
        ..Default::default()
    };
    fresh.seed_horizontal(&base, viewport, viewport, (1.0, 1.0));
    let (ok, rejects, _) = fresh.horizontal_diag_stats();
    assert_eq!(ok, 0);
    assert_eq!(
        rejects[super::super::horizontal::SeedReject::PartialQuality as usize],
        1
    );
    assert!(fresh.horizontal().is_none());
}

/// 横向画布已平移且覆盖区发生环偏移后，局部重绘必须按环地址写入并
/// 与完整重绘在屏幕采样上逐像素一致（含跨纹理物理边界回绕）。
#[test]
fn partial_refresh_on_panned_ring_canvas_matches_reference() {
    use super::low_load::compare_plan_with_reference;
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
    state.force_chunk_budget(4096);
    for _ in 0..3 {
        let _ = custom_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
            viewport,
            11,
            11,
            11,
            None,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
    // 向右滚动 200 逻辑像素：横向画布环覆盖区发生偏移。
    let mut panned = base;
    panned.scroll_x += 200.0;
    for _ in 0..200 {
        let _ = custom_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &panned,
            viewport,
            11,
            11,
            11,
            None,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        if let Some(target) = state.horizontal_test_shift_floor(&panned, viewport)
            && state
                .horizontal_test_status()
                .is_some_and(|(covered, pending)| covered == target && !pending)
            && !state.has_in_flight()
        {
            break;
        }
    }
    assert!(state.horizontal().is_some(), "平移后应保持横向画布");

    // tick 460..470 在平移后的可见区内，且规范列回绕跨越物理纹理边界。
    let mut notes = key48_notes();
    notes.push(yinhe_wgpu::NoteInstance {
        start_tick: 460,
        end_tick: 470,
        packed: yinhe_wgpu::NoteInstance::pack(48, 0, 120),
    });
    notes.sort_by_key(|n| n.start_tick);
    assert!(renderer.try_incremental_key_upload(48, &notes, 2));
    let dirty = [super::super::DirtyKeyRange {
        key: 48,
        tick_lo: 460,
        tick_hi: 470,
    }];
    let refreshes_before = state.partial_refresh_stats().0;
    let out = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &panned,
        viewport,
        12,
        12,
        11,
        Some(&dirty),
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let (refreshes, rects, _, skipped) = state.partial_refresh_stats();
    assert_eq!(skipped, 0, "平移后单音符编辑仍应走局部刷新");
    assert_eq!(refreshes, refreshes_before + 1);
    assert!(rects >= 1, "回绕脏区至少产生一个物理矩形");
    let raw = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &panned);
    let (mismatches, _keyboard_cols) =
        compare_plan_with_reference(&out.paint, &panned, viewport, &raw, &reference);
    assert_eq!(mismatches, 0, "平移后局部刷新必须与完整重绘逐像素一致");
}

/// 回归：环画布已发生覆盖区偏移后遇到数据/样式失效，旧画面预览必须继续
/// 通过环形采样显示，不能把旋转后的纹理当固定前缓冲用 placement 采样。
#[test]
fn ring_shifted_preview_stays_ring_sampled_after_data_invalidation() {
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
    state.force_chunk_budget(4096);
    for _ in 0..3 {
        let _ = custom_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
            viewport,
            11,
            11,
            11,
            None,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
    let mut panned = base;
    panned.scroll_x += 200.0;
    for _ in 0..200 {
        let _ = custom_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &panned,
            viewport,
            11,
            11,
            11,
            None,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        if let Some(target) = state.horizontal_test_shift_floor(&panned, viewport)
            && state
                .horizontal_test_status()
                .is_some_and(|(covered, pending)| covered == target && !pending)
            && !state.has_in_flight()
        {
            break;
        }
    }
    let settled = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &panned,
        viewport,
        11,
        11,
        11,
        None,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let PaintPlan::Horizontal(before_display) = settled.paint else {
        panic!("平移稳定后应使用环画布显示: {:?}", settled.paint);
    };
    assert_ne!(
        state.horizontal_test_status().expect("横向状态").0,
        0,
        "覆盖区应已发生环偏移"
    );
    let raw = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let (expected, uncovered) = sample_horizontal_display(&before_display, &panned, viewport, &raw);
    assert_eq!(uncovered, 0);

    state.force_chunk_budget(1);
    let out = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &panned,
        viewport,
        20,
        20,
        11,
        None,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(
        matches!(out.paint, PaintPlan::Horizontal(_)),
        "环偏移后数据失效仍须按环画布预览旧内容，实际 {:?}",
        out.paint
    );
    let PaintPlan::Horizontal(display) = out.paint else {
        unreachable!();
    };
    let raw_after = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let (shown, uncovered) = sample_horizontal_display(&display, &panned, viewport, &raw_after);
    assert_eq!(uncovered, 0);
    assert_eq!(shown, expected, "环偏移后的旧画面预览不得发生坐标错位");
    let (_, _, invalidations) = state.horizontal_diag_stats();
    assert!(invalidations[super::super::horizontal::InvalidateReason::Data as usize] >= 1);
}

pub(super) fn summary_fixture(
    viewport: (u32, u32),
) -> Option<(
    std::sync::Arc<eframe::egui_wgpu::RenderState>,
    yinhe_wgpu::InstanceRenderer,
    crate::render_context::RenderContext,
    Uniforms,
)> {
    let wgpu_state = headless_render_state()?;
    let mut renderer = yinhe_wgpu::InstanceRenderer::new(
        wgpu_state.device.clone(),
        wgpu_state.queue.clone(),
        wgpu_state.target_format,
    );
    if !renderer.supports_progressive_batches() {
        eprintln!("GUARD_SKIP: headless GPU 不支持 progressive batches");
        return None;
    }
    renderer.set_lod_enabled(true);
    renderer.begin_streaming_cull_upload();
    for idx in 0..3 {
        let notes = rich_key_notes(idx);
        let key = (48 + idx * 4) as u8;
        assert!(renderer.stream_upload_key_raw(key, &notes, 1));
        let summary =
            yinhe_wgpu::build_key_summary(key, &notes, yinhe_wgpu::SUMMARY_BLOCK_TICKS[0]);
        assert!(renderer.stream_upload_key_summary(0, key, &summary));
    }
    renderer.upload_track_colors(&[
        [0.85, 0.25, 0.2, 1.0],
        [0.25, 0.75, 0.35, 1.0],
        [0.3, 0.45, 0.9, 1.0],
    ]);
    renderer.upload_track_mask(&[true, true, true]);
    renderer.upload_track_selected(&[1u16].into_iter().collect());
    renderer.upload_selection(&yinhe_wgpu::build_selection_uniform(
        &yinhe_core::Selection::default(),
    ));
    let render_ctx = crate::render_context::RenderContext::from_render_state(
        std::sync::Arc::clone(&wgpu_state),
        viewport.0,
        viewport.1,
    );
    let mut base = uniforms(0, 0.0005, 0.0, 620.0, 10.0, 0);
    base.width = viewport.0 as f32;
    base.keyboard_width = 60.0;
    Some((wgpu_state, renderer, render_ctx, base))
}

/// LOD Summary 同样使用横向循环画布局部补列，并与强制摘要整帧逐像素一致。
#[test]
fn summary_lod_horizontal_pan_matches_full_render() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some((wgpu_state, mut renderer, mut render_ctx, base)) = summary_fixture(viewport) else {
        return;
    };
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    let frame_sigs = |state: &mut ProgressiveState,
                      renderer: &mut yinhe_wgpu::InstanceRenderer,
                      render_ctx: &mut crate::render_context::RenderContext,
                      budget: &mut SharedFrameBudget,
                      u: &Uniforms| {
        budget.begin_frame();
        renderer.upload_uniforms(*u);
        state.frame(FrameRequest {
            render_ctx,
            renderer,
            uniforms: u,
            version: ContentVersion::new(11, 11),
            doc_id: 1,
            dirty_ranges: None,
            style_dirty_ranges: None,
            requested_physical: viewport,
            lod_enabled: true,
            selected_has_notes: true,
        })
    };
    let first = frame_sigs(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
    );
    let _ = wgpu_state.device.poll(wgpu::PollType::wait_indefinitely());
    let front = state.front.as_ref().expect("摘要整帧应完成");
    assert!(matches!(front.quality, RenderedQuality::Summary(0)));
    assert!(state.horizontal().is_some(), "摘要层应建立横向画布");
    let _ = first;
    state.force_chunk_budget(1);
    let mut u = base;
    for _ in 0..80 {
        let _ = wgpu_state.device.poll(wgpu::PollType::wait_indefinitely());
        let out = frame_sigs(&mut state, &mut renderer, &mut render_ctx, &mut budget, &u);
        if state.has_in_flight() {
            continue;
        }
        if matches!(out.paint, PaintPlan::Horizontal(_)) {
            break;
        }
    }
    // 横向平移一小段并追平所有摘要补列。
    u.scroll_x += 30.0;
    let mut last_paint = None;
    for _ in 0..200 {
        let _ = wgpu_state.device.poll(wgpu::PollType::wait_indefinitely());
        let out = frame_sigs(&mut state, &mut renderer, &mut render_ctx, &mut budget, &u);
        last_paint = Some(out.paint);
        if let Some(target) = state.horizontal_test_shift_floor(&u, viewport)
            && state
                .horizontal_test_status()
                .is_some_and(|(covered, pending)| covered == target && !pending)
            && !state.has_in_flight()
        {
            break;
        }
    }
    let Some(PaintPlan::Horizontal(display)) = last_paint else {
        panic!("摘要平移应保持循环画布: {last_paint:?}");
    };
    let raw = read_rgba(
        &wgpu_state.device,
        &wgpu_state.queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &u);
    let (sampled, uncovered) = sample_horizontal_display(&display, &u, viewport, &raw);
    assert_eq!(uncovered, 0);
    let sx = f64::from(viewport.0) / f64::from(u.width);
    let px0 = (f64::from(u.keyboard_width) * sx).ceil() as u32;
    let mut mismatches = 0usize;
    for py in 0..viewport.1 {
        for px in px0..viewport.0 {
            let idx = (py * viewport.0 + px) as usize;
            if sampled[idx] != reference[idx] {
                mismatches += 1;
            }
        }
    }
    assert_eq!(mismatches, 0, "摘要横向平移必须与强制摘要整帧逐像素一致");
}

/// LOD 摘要层隐藏导致的整 key 行脏范围必须走局部矩形刷新，不得后退为整帧
/// 隐藏重建；像素与更新后的完整摘要绘制逐像素一致。
#[test]
fn summary_hidden_key_row_refreshes_locally_without_full_redraw() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some((wgpu_state, mut renderer, mut render_ctx, base)) = summary_fixture(viewport) else {
        return;
    };
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    state.force_chunk_budget(4096);
    let frame = |state: &mut ProgressiveState,
                 renderer: &mut yinhe_wgpu::InstanceRenderer,
                 render_ctx: &mut crate::render_context::RenderContext,
                 budget: &mut SharedFrameBudget,
                 data_sig: u64,
                 dirty: Option<&[super::super::DirtyKeyRange]>| {
        budget.begin_frame();
        renderer.upload_uniforms(base);
        state.frame(FrameRequest {
            render_ctx,
            renderer,
            uniforms: &base,
            version: ContentVersion::new(data_sig, 11),
            doc_id: 1,
            dirty_ranges: dirty,
            style_dirty_ranges: dirty,
            requested_physical: viewport,
            lod_enabled: true,
            selected_has_notes: true,
        })
    };
    let _ = frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        11,
        None,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(matches!(
        state.front.as_ref().expect("摘要整帧").quality,
        RenderedQuality::Summary(0)
    ));
    let full_before = state.perf_snapshot().full_redraws;

    // 更新 key48 摘要（模拟隐藏一个可见音符后整键摘要重建）。
    let mut notes = key48_notes();
    notes.retain(|n| n.start_tick != 166);
    let summary = yinhe_wgpu::build_key_summary(48, &notes, yinhe_wgpu::SUMMARY_BLOCK_TICKS[0]);
    assert!(renderer.try_incremental_summary_key(0, 48, &summary));
    let dirty = [super::super::DirtyKeyRange {
        key: 48,
        tick_lo: 0,
        tick_hi: u32::MAX,
    }];
    let out = frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        12,
        Some(&dirty),
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let (refreshes, rects, _, skipped) = state.partial_refresh_stats();
    assert_eq!(skipped, 0, "摘要整 key 行脏范围应允许局部刷新");
    assert_eq!(refreshes, 1);
    assert_eq!(rects, 1);
    assert_eq!(
        state.perf_snapshot().full_redraws,
        full_before,
        "摘要局部刷新不得退化整帧耗时"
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
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &base);
    assert_eq!(raw, reference, "摘要局部刷新必须与完整摘要重绘逐像素一致");
}

/// 回归 a929825c：摘要横向画布缩放失效后，pump_horizontal 以 None 请求整帧
/// 重绘，前缓冲质量必须来自绘制端实际返回层（Summary），不能误记为 Raw。
#[test]
fn summary_horizontal_zoom_fallback_records_actual_summary_quality() {
    use crate::paint_budget::SharedFrameBudget;

    let viewport = (320u32, 200u32);
    let Some((wgpu_state, mut renderer, mut render_ctx, base)) = summary_fixture(viewport) else {
        return;
    };
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    let frame = |state: &mut ProgressiveState,
                 renderer: &mut yinhe_wgpu::InstanceRenderer,
                 render_ctx: &mut crate::render_context::RenderContext,
                 budget: &mut SharedFrameBudget,
                 u: &Uniforms| {
        budget.begin_frame();
        renderer.upload_uniforms(*u);
        state.frame(FrameRequest {
            render_ctx,
            renderer,
            uniforms: u,
            version: ContentVersion::new(11, 11),
            doc_id: 1,
            dirty_ranges: None,
            style_dirty_ranges: None,
            requested_physical: viewport,
            lod_enabled: true,
            selected_has_notes: true,
        })
    };
    let _ = frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
    );
    let _ = wgpu_state.device.poll(wgpu::PollType::wait_indefinitely());
    assert!(
        matches!(
            state.front.as_ref().expect("摘要整帧应完成").quality,
            RenderedQuality::Summary(0)
        ),
        "初始摘要画布应记录 Summary(0)"
    );
    assert!(state.horizontal().is_some());
    // 让首帧在途完成并清空（同一基础视口不产生新工作）。
    for _ in 0..8 {
        let _ = wgpu_state.device.poll(wgpu::PollType::wait_indefinitely());
        let _ = frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
        );
        if !state.has_in_flight() {
            break;
        }
    }
    assert!(!state.has_in_flight());
    state.force_chunk_budget(1);
    state.gpu_ms_per_chunk = 0.0;

    let mut zoomed = base;
    zoomed.pixels_per_tick *= 1.5;
    let _ = frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &zoomed,
    );
    let _ = wgpu_state.device.poll(wgpu::PollType::wait_indefinitely());
    let front = state.front.as_ref().expect("缩放回退整帧后应保留前缓冲");
    assert!(
        matches!(front.quality, RenderedQuality::Summary(0)),
        "实际按摘要层绘制时不得误记为 Raw，实际 {:?}",
        front.quality
    );
    assert_eq!(
        renderer.lod_block(),
        Some(yinhe_wgpu::SUMMARY_BLOCK_TICKS[0])
    );
    assert!(state.horizontal().is_some(), "整帧后应重新建立横向画布");
}

/// `plan_style_dirty` 只在选区/轨道配色变化时给出受影响 key 行；
/// 选区变化取新旧 key 并集；配色变化按轨道有音符的 key 定位；非局部样式变化回退全帧。
#[test]
fn plan_style_dirty_tracks_selection_and_track_colors() {
    use std::sync::Arc;
    use yinhe_core::{NoteEvent, TrackData, YinModel};
    use yinhe_types::{KEY_COUNT, NoteSource};

    let mut model = YinModel {
        tracks: vec![
            Arc::new(TrackData::new(0, 0)),
            Arc::new(TrackData::new(1, 0)),
        ],
        ..Default::default()
    };
    let ev = |id, key| NoteEvent {
        id,
        start_tick: 0,
        end_tick: 60,
        key,
        velocity: 100,
    };
    model.load_track_notes(vec![vec![ev(1, 60)], vec![ev(2, 62)]]);
    assert!(NoteSource::tracks_key_presence(
        &model,
        &[0],
        &mut [false; KEY_COUNT]
    ));
    let model = Arc::new(model);
    let colors = [[0.85f32, 0.25, 0.2, 1.0], [0.25, 0.75, 0.35, 1.0]];

    let mut state = ProgressiveState::default();
    let empty = [0u64; KEY_COUNT / 64];
    assert!(
        state
            .plan_style_dirty(Some(&model), 1, Some(empty), &colors, 7)
            .is_none(),
        "首次调用只建立快照"
    );
    let mut sel_mask = [0u64; KEY_COUNT / 64];
    sel_mask[60 / 64] |= 1u64 << 60;
    sel_mask[63 / 64] |= 1u64 << 63;
    let ranges = state
        .plan_style_dirty(Some(&model), 2, Some(sel_mask), &colors, 7)
        .expect("选区变化应给局部范围");
    assert_eq!(
        ranges.iter().map(|r| r.key).collect::<Vec<_>>(),
        vec![60, 63],
        "新旧选区覆盖的 key 都应重绘"
    );
    assert!(
        ranges
            .iter()
            .all(|r| r.tick_lo == 0 && r.tick_hi == u32::MAX)
    );
    assert!(
        state
            .plan_style_dirty(Some(&model), 2, Some(sel_mask), &colors, 7)
            .is_none(),
        "无变化不应重复产生脏范围"
    );

    let colors2 = [[0.9, 0.2, 0.3, 1.0], colors[1]];
    let ranges = state
        .plan_style_dirty(Some(&model), 2, Some(sel_mask), &colors2, 7)
        .expect("轨道配色变化应给局部范围");
    assert_eq!(ranges.iter().map(|r| r.key).collect::<Vec<_>>(), vec![60]);

    let colors3 = [colors2[0], [0.1, 0.5, 0.6, 1.0]];
    let ranges = state
        .plan_style_dirty(Some(&model), 2, Some(sel_mask), &colors3, 7)
        .expect("另一轨道配色变化应给局部范围");
    assert_eq!(ranges.iter().map(|r| r.key).collect::<Vec<_>>(), vec![62]);

    assert!(
        state
            .plan_style_dirty(Some(&model), 2, Some(sel_mask), &colors3, 8)
            .is_none(),
        "非局部样式变化应回退整帧路径"
    );
}

/// 选区高亮变化按受影响 key 行局部重绘，在横向环画布上与完整重绘逐像素一致，
/// 且清除选区后可恢复初始像素。
#[test]
fn selection_style_partial_refresh_matches_full_render() {
    use crate::paint_budget::SharedFrameBudget;
    use yinhe_types::KEY_COUNT;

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
    let colors = [
        [0.85f32, 0.25, 0.2, 1.0],
        [0.25, 0.75, 0.35, 1.0],
        [0.3, 0.45, 0.9, 1.0],
    ];
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    state.force_chunk_budget(4096);
    let empty = [0u64; KEY_COUNT / 64];
    let _ = state.plan_style_dirty(None, 1, Some(empty), &colors, 7);
    for _ in 0..3 {
        let _ = custom_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
            viewport,
            11,
            11,
            11,
            None,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
    assert!(state.horizontal().is_some(), "初始整帧后应有横向环画布");
    let before = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let full_before = state.perf_snapshot().full_redraws;
    let updates_before = state.perf_snapshot().texture_updates;

    // 选中 key48 的一段音符（tick 100..200）。
    let mut sel = yinhe_core::Selection::default();
    sel.add_rect(100, 200, 48, 48);
    renderer.upload_selection(&yinhe_wgpu::build_selection_uniform(&sel));
    let mut selected_u = base;
    selected_u.sel_rect_count = 1;
    let mut mask = [0u64; KEY_COUNT / 64];
    mask[48 / 64] |= 1u64 << 48;
    let ranges = state
        .plan_style_dirty(None, 2, Some(mask), &colors, 7)
        .expect("选区变化应产生局部行范围");
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].key, 48);
    let out = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &selected_u,
        viewport,
        12,
        11,
        12,
        Some(&ranges),
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let (refreshes, rects, chunks, skipped) = state.partial_refresh_stats();
    assert_eq!(skipped, 0, "选区样式变化应走局部路径");
    assert_eq!(refreshes, 1);
    assert_eq!(rects, 1, "单 key 选区变化只重绘该 key 行");
    assert!(chunks > 0);
    assert_eq!(
        state.perf_snapshot().full_redraws,
        full_before,
        "选区样式局部刷新不得触发整帧重绘"
    );
    assert_eq!(state.perf_snapshot().texture_updates, updates_before + 1);
    assert!(matches!(
        out.paint,
        PaintPlan::Preview(_) | PaintPlan::Horizontal(_)
    ));
    let partial = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    assert_ne!(partial, before, "选中高亮应实际改变画面像素");
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &selected_u);
    assert_eq!(
        partial, reference,
        "选区变化局部重绘必须与完整重绘逐像素一致"
    );

    // 清除选区：旧选区覆盖的 key48 行需重绘回未选中样式。
    renderer.upload_selection(&yinhe_wgpu::build_selection_uniform(
        &yinhe_core::Selection::default(),
    ));
    let ranges = state
        .plan_style_dirty(None, 3, Some(empty), &colors, 7)
        .expect("清除选区应产生旧 key 行范围");
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].key, 48);
    let _ = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        13,
        11,
        13,
        Some(&ranges),
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let cleared = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let reference_base = render_full_reference(&wgpu_state, &mut renderer, viewport, &base);
    assert_eq!(
        cleared, reference_base,
        "清除选区局部重绘必须与完整重绘逐像素一致"
    );
}

/// 固定前缓冲（未建立横向画布）上的选区样式局部刷新：整行脏 tick 范围会被
/// 夹到可见时间范围，重绘结果与完整重绘逐像素一致。
#[test]
fn selection_style_partial_refresh_fixed_front_matches_full_render() {
    use crate::paint_budget::SharedFrameBudget;
    use yinhe_types::KEY_COUNT;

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
    // 键盘列物理像素不对齐，横向画布拒绝建立，走固定前缓冲重投影/局部路径。
    base.keyboard_width = 61.3;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let colors = [
        [0.85f32, 0.25, 0.2, 1.0],
        [0.25, 0.75, 0.35, 1.0],
        [0.3, 0.45, 0.9, 1.0],
    ];
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    state.force_chunk_budget(4096);
    let empty = [0u64; KEY_COUNT / 64];
    let _ = state.plan_style_dirty(None, 1, Some(empty), &colors, 7);
    for _ in 0..3 {
        let _ = custom_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
            viewport,
            11,
            11,
            11,
            None,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
    assert!(
        state.horizontal().is_none(),
        "键盘列未对齐时不应建立横向画布"
    );
    let full_before = state.perf_snapshot().full_redraws;
    let mut sel = yinhe_core::Selection::default();
    sel.add_rect(100, 200, 48, 48);
    renderer.upload_selection(&yinhe_wgpu::build_selection_uniform(&sel));
    let mut selected_u = base;
    selected_u.sel_rect_count = 1;
    let mut mask = [0u64; KEY_COUNT / 64];
    mask[48 / 64] |= 1u64 << 48;
    let ranges = state
        .plan_style_dirty(None, 2, Some(mask), &colors, 7)
        .expect("选区变化应产生局部行范围");
    let _ = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &selected_u,
        viewport,
        12,
        11,
        12,
        Some(&ranges),
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let (refreshes, rects, _, skipped) = state.partial_refresh_stats();
    assert_eq!(skipped, 0, "固定前缓冲选区变化应走局部路径");
    assert_eq!(refreshes, 1);
    assert_eq!(rects, 1);
    assert_eq!(state.perf_snapshot().full_redraws, full_before);
    let partial = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &selected_u);
    assert_eq!(
        partial, reference,
        "固定前缓冲选区局部重绘必须与完整重绘逐像素一致"
    );
}

/// 纵向平移后环画布的覆盖行发生回绕：局部音符编辑必须按规范行映射到物理
/// 矩形，合成结果与完整重绘逐像素一致。
#[test]
fn partial_refresh_after_vertical_pan_matches_full_render() {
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
    state.force_chunk_budget(4096);
    for _ in 0..3 {
        let _ = custom_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
            viewport,
            11,
            11,
            11,
            None,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
    assert!(state.horizontal().is_some());
    let sx = f64::from(viewport.0) / f64::from(base.width);
    let sy = f64::from(viewport.1) / f64::from(base.height);
    let mut panned = base;
    panned.scroll_x += (6.0 / sx) as f32;
    panned.scroll_y += (20.0 / sy) as f32;
    let _ = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &panned,
        viewport,
        11,
        11,
        11,
        None,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(state.horizontal().is_some(), "纵向平移后应保留环画布");
    assert_eq!(
        state.horizontal_test_status_2d().map(|s| (s.0, s.1)),
        state
            .horizontal_test_shift_floor(&panned, viewport)
            .zip(state.horizontal_test_shift_y_floor(&panned)),
        "二维覆盖区应追平目标"
    );

    let mut notes = key48_notes();
    notes.push(yinhe_wgpu::NoteInstance {
        start_tick: 150,
        end_tick: 190,
        packed: yinhe_wgpu::NoteInstance::pack(48, 0, 120),
    });
    notes.sort_by_key(|n| n.start_tick);
    assert!(renderer.try_incremental_key_upload(48, &notes, 2));
    let dirty = [super::super::DirtyKeyRange {
        key: 48,
        tick_lo: 150,
        tick_hi: 190,
    }];
    let refreshes_before = state.partial_refresh_stats().0;
    let full_before = state.perf_snapshot().full_redraws;
    let out = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &panned,
        viewport,
        12,
        12,
        11,
        Some(&dirty),
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let (refreshes, _, _, skipped) = state.partial_refresh_stats();
    assert_eq!(skipped, 0, "纵向平移后的局部编辑应走局部矩形路径");
    assert_eq!(refreshes, refreshes_before + 1);
    assert_eq!(state.perf_snapshot().full_redraws, full_before);
    let PaintPlan::Horizontal(display) = out.paint else {
        panic!("纵向平移后的局部刷新应返回环合成: {:?}", out.paint);
    };
    let tex = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &panned);
    let (sampled, uncovered) = sample_horizontal_display(&display, &panned, viewport, &tex);
    assert_eq!(uncovered, 0);
    let mut mismatches = 0usize;
    let sx_scale = f64::from(viewport.0) / f64::from(panned.width);
    let px0 = (f64::from(panned.keyboard_width) * sx_scale).ceil() as u32;
    for py in 0..viewport.1 {
        for px in px0..viewport.0 {
            let idx = (py * viewport.0 + px) as usize;
            if sampled[idx] != reference[idx] {
                mismatches += 1;
            }
        }
    }
    assert_eq!(
        mismatches, 0,
        "纵向平移后的局部刷新必须与完整重绘逐像素一致"
    );
}

/// 回归：隐藏渐进完成时视口已经移动，且新前缓冲的环画布在同一帧被平移
/// 偏移后，placed_after_detail 分支仍必须走环画布合成，不能按固定纹理
/// 拒绝采样成 Blank（整帧空屏）。
#[test]
fn placed_after_detail_with_shifted_ring_stays_horizontal_not_blank() {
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
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    state.force_chunk_budget(4096);
    for _ in 0..3 {
        let _ = custom_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
            viewport,
            11,
            11,
            11,
            None,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
    let mut panned = base;
    panned.scroll_x += 200.0;
    for _ in 0..200 {
        let _ = custom_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &panned,
            viewport,
            11,
            11,
            11,
            None,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        if let Some(target) = state.horizontal_test_shift_floor(&panned, viewport)
            && state
                .horizontal_test_status()
                .is_some_and(|(covered, pending)| covered == target && !pending)
            && !state.has_in_flight()
        {
            break;
        }
    }
    let settled = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &panned,
        viewport,
        11,
        11,
        11,
        None,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(
        matches!(settled.paint, PaintPlan::Horizontal(_)),
        "平移稳定后应使用环画布显示: {:?}",
        settled.paint
    );
    assert_ne!(
        state.horizontal_test_status().expect("横向状态").0,
        0,
        "覆盖区应已发生环偏移"
    );

    state.placed_after_detail = true;
    let out = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &panned,
        viewport,
        11,
        11,
        11,
        None,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(
        matches!(out.paint, PaintPlan::Horizontal(_)),
        "placed_after_detail 遇到已偏移环画布必须继续环合成，不得变 Blank: {:?}",
        out.paint
    );
}

/// 连续编辑：在途提交期间局部矩形仍按队列顺序立即重绘，不丢上一笔；
/// 低预算暂时跳过时脏范围跨帧保留并在预算恢复后合并补画，不退化整帧重建。
#[test]
fn pending_note_edits_merge_across_in_flight_and_retry() {
    use crate::paint_budget::SharedFrameBudget;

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
    // 键盘列不对齐使横向环画布不建立，走固定前缓冲局部刷新路径。
    base.keyboard_width = 61.3;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    state.force_chunk_budget(4096);
    for _ in 0..3 {
        let _ = custom_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
            viewport,
            11,
            11,
            11,
            None,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
    let full_before = state.perf_snapshot().full_redraws;
    let busy = || {
        InFlight::test_pending(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            false,
        )))
    };

    // 编辑 1：上一提交仍在途时编辑，局部矩形仍立即提交，前缓冲不保留旧像素。
    let mut k48 = key48_notes();
    k48.push(yinhe_wgpu::NoteInstance {
        start_tick: 340,
        end_tick: 350,
        packed: yinhe_wgpu::NoteInstance::pack(48, 0, 120),
    });
    k48.sort_by_key(|n| n.start_tick);
    assert!(renderer.try_incremental_key_upload(48, &k48, 2));
    let r1 = [super::super::DirtyKeyRange {
        key: 48,
        tick_lo: 340,
        tick_hi: 350,
    }];
    state.in_flight = Some(busy());
    let out = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        12,
        12,
        11,
        Some(&r1),
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(
        matches!(out.paint, PaintPlan::Preview(_) | PaintPlan::Horizontal(_)),
        "在途编辑后仍应显示有效画面"
    );
    let (refreshes, rects, _, skipped) = state.partial_refresh_stats();
    assert_eq!(skipped, 0, "在途时局部矩形仍应按队列顺序提交");
    assert_eq!(refreshes, 1);
    assert_eq!(rects, 1);
    assert_eq!(state.front.as_ref().expect("前缓冲").version.data, 12);
    let pixels = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &base);
    assert_eq!(pixels, reference, "在途局刷后画面应与完整重绘一致");

    // 编辑 2：预算不足时暂缓局部刷新，两处脏范围必须保留到下一帧合并补画。
    state.in_flight = None;
    state.force_chunk_budget(1);
    let mut k52 = rich_key_notes(1);
    k52.push(yinhe_wgpu::NoteInstance {
        start_tick: 150,
        end_tick: 160,
        packed: yinhe_wgpu::NoteInstance::pack(52, 0, 120),
    });
    k52.sort_by_key(|n| n.start_tick);
    assert!(renderer.try_incremental_key_upload(52, &k52, 3));
    let r2 = [
        super::super::DirtyKeyRange {
            key: 52,
            tick_lo: 150,
            tick_hi: 160,
        },
        super::super::DirtyKeyRange {
            key: 48,
            tick_lo: 420,
            tick_hi: 430,
        },
    ];
    let k48_more = {
        let mut notes = k48.clone();
        notes.push(yinhe_wgpu::NoteInstance {
            start_tick: 420,
            end_tick: 430,
            packed: yinhe_wgpu::NoteInstance::pack(48, 0, 120),
        });
        notes.sort_by_key(|n| n.start_tick);
        notes
    };
    assert!(renderer.try_incremental_key_upload(48, &k48_more, 3));
    let out = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        13,
        13,
        11,
        Some(&r2),
    );
    assert!(matches!(
        out.paint,
        PaintPlan::Preview(_) | PaintPlan::Horizontal(_)
    ));
    assert_eq!(
        state.partial_refresh_stats().3,
        1,
        "多矩形超出预算时应暂缓局部刷新"
    );
    assert_eq!(
        state.front.as_ref().expect("旧前缓冲").version.data,
        12,
        "暂缓时前缓冲仍是旧数据版本"
    );

    // 预算恢复且没有新编辑：上一帧保留的全部脏范围应合并补画。
    state.force_chunk_budget(4096);
    state.in_flight = None;
    let out = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        13,
        13,
        11,
        None,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(matches!(
        out.paint,
        PaintPlan::Preview(_) | PaintPlan::Horizontal(_)
    ));
    let (refreshes, rects, _, _) = state.partial_refresh_stats();
    assert_eq!(refreshes, 2, "预算恢复后应补画保留的局部范围");
    assert_eq!(rects, 3, "两次暂缓编辑的脏 key 行都必须重绘");
    assert_eq!(state.front.as_ref().expect("新前缓冲").version.data, 13);
    assert_eq!(
        state.perf_snapshot().full_redraws,
        full_before,
        "补齐保留范围不应退化整帧重绘"
    );
    let pixels = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &base);
    assert_eq!(pixels, reference, "合并重绘后不得丢失任何一次编辑");
}

/// 编辑开始时隐藏源音符的局部刷新不得因上一提交仍在途而跳过/留下旧像素：
/// 局部矩形在已提交命令之后按队列顺序执行，源位置立即清掉、旁观音符连续。
#[test]
fn hidden_edit_start_refreshes_local_rect_during_in_flight_without_stale_source() {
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
    state.force_chunk_budget(4096);
    for _ in 0..3 {
        let _ = custom_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
            viewport,
            11,
            11,
            11,
            None,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
    assert!(state.horizontal().is_some(), "初始整帧后应建立横向画布");
    let mut notes = key48_notes();
    let removed = notes
        .iter()
        .copied()
        .find(|n| n.start_tick == 166)
        .expect("fixture note at 166");
    notes.retain(|n| n.start_tick != removed.start_tick);
    assert!(renderer.try_incremental_key_upload(48, &notes, 2));
    let dirty = [super::super::DirtyKeyRange {
        key: 48,
        tick_lo: 166,
        tick_hi: removed.end_tick.max(167),
    }];
    state.in_flight = Some(InFlight::test_pending(std::sync::Arc::new(
        std::sync::atomic::AtomicBool::new(false),
    )));
    let full_before = state.perf_snapshot().full_redraws;
    let out = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
        12,
        12,
        11,
        Some(&dirty),
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(matches!(
        out.paint,
        PaintPlan::Preview(_) | PaintPlan::Horizontal(_)
    ));
    let (refreshes, _, _, skipped) = state.partial_refresh_stats();
    assert_eq!(skipped, 0, "在途时局部矩形仍应按队列顺序立即提交");
    assert_eq!(refreshes, 1);
    assert_eq!(
        state.front.as_ref().expect("前缓冲").version.data,
        12,
        "局部刷新后前缓冲版本应立即追平"
    );
    assert_eq!(
        state.perf_snapshot().full_redraws,
        full_before,
        "单音符隐藏不得退化为整帧重建"
    );
    let pixels = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &base);
    assert_eq!(
        pixels, reference,
        "源音符移除后画布必须与完整重绘一致（旁观音符保持连续）"
    );
}

/// 同一帧同时改变音符几何与选区高亮（例如组选拖动松手后会平移选框）：
/// 两项脏范围的并集必须能在一次局部提交内完成，不能退回整帧隐藏重建。
#[test]
fn combined_data_and_style_edit_refreshes_locally_in_one_submit() {
    use crate::paint_budget::SharedFrameBudget;
    use yinhe_types::KEY_COUNT;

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
    state.force_chunk_budget(4096);
    let colors = [
        [0.85f32, 0.25, 0.2, 1.0],
        [0.25, 0.75, 0.35, 1.0],
        [0.3, 0.45, 0.9, 1.0],
    ];
    let empty = [0u64; KEY_COUNT / 64];
    let _ = state.plan_style_dirty(None, 1, Some(empty), &colors, 7);
    for _ in 0..3 {
        let _ = custom_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &base,
            viewport,
            11,
            11,
            11,
            None,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
    let full_before = state.perf_snapshot().full_redraws;
    let updates_before = state.perf_snapshot().texture_updates;

    let mut k48 = key48_notes();
    k48.push(yinhe_wgpu::NoteInstance {
        start_tick: 340,
        end_tick: 350,
        packed: yinhe_wgpu::NoteInstance::pack(48, 0, 120),
    });
    k48.sort_by_key(|n| n.start_tick);
    assert!(renderer.try_incremental_key_upload(48, &k48, 2));
    let data_range = super::super::DirtyKeyRange {
        key: 48,
        tick_lo: 340,
        tick_hi: 350,
    };

    let mut sel = yinhe_core::Selection::default();
    sel.add_rect(100, 200, 52, 52);
    renderer.upload_selection(&yinhe_wgpu::build_selection_uniform(&sel));
    let mut selected_u = base;
    selected_u.sel_rect_count = 1;
    let mut mask = [0u64; KEY_COUNT / 64];
    mask[52 / 64] |= 1u64 << 52;
    let style_ranges = state
        .plan_style_dirty(None, 2, Some(mask), &colors, 7)
        .expect("选区变化应产生样式行范围");
    assert_eq!(style_ranges.len(), 1);
    let combined: Vec<super::super::DirtyKeyRange> = std::iter::once(data_range)
        .chain(style_ranges.iter().copied())
        .collect();
    let out = custom_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &selected_u,
        viewport,
        12,
        12,
        12,
        Some(&combined),
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(matches!(
        out.paint,
        PaintPlan::Preview(_) | PaintPlan::Horizontal(_)
    ));
    let (refreshes, rects, _, skipped) = state.partial_refresh_stats();
    assert_eq!(skipped, 0, "数据+样式并集应可局部刷新");
    assert_eq!(refreshes, 1);
    assert_eq!(rects, 2, "应同时重绘新增音符与选区样式 key 行");
    assert_eq!(
        state.perf_snapshot().full_redraws,
        full_before,
        "数据+样式并集不得退回整帧重绘"
    );
    assert_eq!(
        state.perf_snapshot().texture_updates,
        updates_before + 1,
        "一次局部提交完成"
    );
    let pixels = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let reference = render_full_reference(&wgpu_state, &mut renderer, viewport, &selected_u);
    assert_eq!(pixels, reference, "并集局部刷新必须与完整重绘逐像素一致");
}
