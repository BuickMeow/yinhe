//! Latest Request Wins 回归：全曲大任务进行到任意进度时突然放大到局部，
//! 旧任务必须立即让位给最新视口，不能等待旧扫描补完。

use super::low_load::compare_plan_with_reference;
use super::*;
use crate::paint_budget::SharedFrameBudget;

struct ScanFixture {
    wgpu_state: std::sync::Arc<eframe::egui_wgpu::RenderState>,
    renderer: yinhe_wgpu::InstanceRenderer,
    render_ctx: crate::render_context::RenderContext,
    base: Uniforms,
}

fn scan_fixture(viewport: (u32, u32)) -> Option<ScanFixture> {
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
    // 单 key 4096 个音符，全曲视图约 16 chunk；放大到局部后仅 1 chunk。
    let notes: Vec<NoteInstance> = (0..4096u32)
        .map(|i| NoteInstance {
            start_tick: i * 2,
            end_tick: i * 2 + 1,
            packed: NoteInstance::pack(60, 0, 100),
        })
        .collect();
    assert!(renderer.stream_upload_key_raw(60, &notes, 1));
    renderer.upload_track_colors(&[[0.8, 0.2, 0.2, 1.0]]);
    renderer.upload_track_mask(&[true]);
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
    let base = uniforms(0, 0.05, 0.0, 620.0, 10.0, 0);
    Some(ScanFixture {
        wgpu_state,
        renderer,
        render_ctx,
        base,
    })
}

#[test]
fn interrupted_full_song_scan_immediately_serves_latest_zoom_request() {
    let viewport = (320u32, 200u32);

    for fraction in [0.1f64, 0.5, 0.9] {
        let Some(fx) = scan_fixture(viewport) else {
            return;
        };
        let ScanFixture {
            wgpu_state,
            mut renderer,
            mut render_ctx,
            base,
        } = fx;
        let device = wgpu_state.device.clone();
        let queue = wgpu_state.queue.clone();
        let mut state = ProgressiveState::default();
        let mut budget = SharedFrameBudget::default();
        state.force_chunk_budget(1);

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
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let total = state
            .detail
            .as_ref()
            .expect("全曲视图超预算后应进入渐进扫描")
            .work
            .total_chunks;
        assert!(total >= 10, "测试样本应覆盖多个渐进批次: total={total}");

        let target_consumed = ((total as f64) * fraction).floor() as u64;
        loop {
            let Some(detail) = state.detail.as_ref() else {
                break;
            };
            let consumed = total - detail.work.remaining_chunks(&detail.cursor);
            if consumed >= target_consumed {
                break;
            }
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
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
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        }
        let old_anchor_ppu = state
            .detail
            .as_ref()
            .expect("到达目标进度前旧扫描不应结束")
            .scene
            .view
            .pixels_per_tick;
        assert!(old_anchor_ppu.to_bits() == base.pixels_per_tick.to_bits());

        // 最新请求：放大到局部，仅需 1 chunk，可以在同一帧直接整帧完成。
        let mut zoomed = base;
        zoomed.pixels_per_tick = 2.0;
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let out = run_progressive_frame_sig(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &zoomed,
            viewport,
            11,
            11,
            false,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());

        assert!(
            state.detail.as_ref().is_none_or(|d| {
                d.scene.view.pixels_per_tick.to_bits() == zoomed.pixels_per_tick.to_bits()
            }),
            "旧锚定扫描必须立即取消，不能被继续推进（fraction={fraction}）"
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
        assert_eq!(
            mismatches, 0,
            "fraction={fraction}: 最新局部视口应在输入当帧精确收敛，不得等待旧扫描"
        );
    }
}
