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
    content_sig: u64,
    data_sig: u64,
    style_sig: u64,
    dirty: Option<&[super::super::DirtyKeyRange]>,
) -> FrameOutput {
    budget.begin_frame();
    renderer.upload_uniforms(*uniforms);
    state.frame(FrameRequest {
        render_ctx,
        renderer,
        uniforms,
        content_sig,
        data_sig,
        style_sig,
        dirty_note_edits: dirty,
        requested_physical: viewport,
        lod_enabled: false,
        selected_has_notes: true,
    })
}

fn key48_notes() -> Vec<yinhe_wgpu::NoteInstance> {
    let key = 48u8;
    let mut notes = Vec::new();
    notes.push(yinhe_wgpu::NoteInstance {
        start_tick: 0,
        end_tick: 900,
        packed: yinhe_wgpu::NoteInstance::pack(key, 0, 84),
    });
    let mut t = 11u32;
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
    assert!(state.horizontal.is_some(), "初始整帧后应建立横向画布");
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
