//! Ghost/擦除/悬停即时叠加层：底图不受污染、移动无残影、慢 GPU/缩放仍即时。

use super::low_load::{LowLoadFixture, LowLoadScene, low_load_fixture};
use super::*;

fn normalized_base(mut base: Uniforms, viewport: (u32, u32)) -> Uniforms {
    base.width = viewport.0 as f32;
    base.height = viewport.1 as f32;
    base.scroll_x = 0.0;
    base.track_count = 1;
    base
}

pub(super) fn copy_and_composite_overlay(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    base_texture: &wgpu::Texture,
    format: wgpu::TextureFormat,
    viewport: (u32, u32),
    overlay: &yinhe_wgpu::ImmediateNoteOverlay,
) -> Vec<[u8; 4]> {
    let out = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ghost_composite_target"),
        size: wgpu::Extent3d {
            width: viewport.0,
            height: viewport.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let out_view = out.create_view(&Default::default());
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_texture(
        base_texture.as_image_copy(),
        out.as_image_copy(),
        wgpu::Extent3d {
            width: viewport.0,
            height: viewport.1,
            depth_or_array_layers: 1,
        },
    );
    {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ghost_composite_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &out_view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_viewport(0.0, 0.0, viewport.0 as f32, viewport.1 as f32, 0.0, 1.0);
        pass.set_scissor_rect(0, 0, viewport.0, viewport.1);
        overlay.paint(&mut pass);
    }
    queue.submit([enc.finish()]);
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("overlay pass poll");
    super::read_rgba(device, queue, &out, viewport.0, viewport.1)
}

pub(super) fn ghost_center_pixel(uniforms: &Uniforms, tick: u32, key: u8, ppu: f32) -> (u32, u32) {
    let x = uniforms.keyboard_width + (tick - uniforms.tick_origin) as f32 * ppu
        - uniforms.scroll_x
        + 4.0;
    let row = uniforms.key_row(key) as f32;
    let y = (uniforms.row_count.max(1) as f32 - 1.0 - row) * uniforms.key_height
        - uniforms.scroll_y
        + uniforms.key_height * 0.5;
    (x as u32, y as u32)
}

#[test]
fn immediate_ghost_moves_and_cancels_without_touching_base_texture() {
    let viewport = (320u32, 200u32);
    let Some(LowLoadFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
    }) = low_load_fixture(viewport, LowLoadScene::Empty, 60.0)
    else {
        return;
    };
    let base = normalized_base(base, viewport);
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = crate::paint_budget::SharedFrameBudget::default();
    let _ = super::run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let base_pixels = super::read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let center = ghost_center_pixel(&base, 50, 60, base.pixels_per_tick);
    let base_px = base_pixels[(center.1 * viewport.0 + center.0) as usize];

    let ghost = |start: u32, end: u32| -> Vec<yinhe_wgpu::NoteInstance> {
        let mut out = Vec::new();
        yinhe_wgpu::build_ghost_note(&mut out, start, end, 60, 0, 100, false);
        out
    };
    let overlay = renderer
        .prepare_immediate_note_overlay(&base, viewport, |out| {
            out.extend(ghost(50, 100));
        })
        .expect("单音符 Ghost 应生成即时叠加层");
    let shown = copy_and_composite_overlay(
        &device,
        &queue,
        render_ctx.front_texture(),
        wgpu_state.target_format,
        viewport,
        &overlay,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let front_after = super::read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    assert_eq!(front_after, base_pixels, "Ghost 不得写回底图纹理");
    let ghost_px = shown[(center.1 * viewport.0 + center.0) as usize];
    assert_ne!(ghost_px, base_px, "Ghost 应显示在目标位置");
    assert!(
        ghost_px[0] > ghost_px[1] && ghost_px[0] > ghost_px[2],
        "Ghost 应使用轨道 0 红色填充，实际 {ghost_px:?}"
    );

    // 移到新位置：旧位置恢复底图像素，新位置立即出现，无残影。
    let moved = renderer
        .prepare_immediate_note_overlay(&base, viewport, |out| {
            out.extend(ghost(0, 20));
        })
        .expect("移动后仍应有叠加层");
    let shown = copy_and_composite_overlay(
        &device,
        &queue,
        render_ctx.front_texture(),
        wgpu_state.target_format,
        viewport,
        &moved,
    );
    assert_eq!(
        shown[(center.1 * viewport.0 + center.0) as usize],
        base_px,
        "移动后旧位置不得残留 Ghost"
    );
    let new_center = ghost_center_pixel(&base, 0, 60, base.pixels_per_tick);
    let moved_px = shown[(new_center.1 * viewport.0 + new_center.0) as usize];
    assert!(
        moved_px[0] > moved_px[1] && moved_px[0] > moved_px[2],
        "新位置应显示 Ghost，实际 {moved_px:?}"
    );

    // 取消拖动：空实例不创建回调，底图始终未被写入过 Ghost，不会残留。
    assert!(
        renderer
            .prepare_immediate_note_overlay(&base, viewport, |_| {})
            .is_none(),
        "空 Ghost 不应生成叠加快照"
    );
    let after_cancel = super::read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    assert_eq!(after_cancel, base_pixels, "取消后底图与初始底图一致");
}

/// 连续拖动回归：每次输入当帧叠加层即更新（0 帧延迟），底图不重建/不取消，
/// 并记录叠加层上传量；用于覆盖慢 GPU 场景之外的主路径。
#[test]
fn continuous_ghost_drag_updates_pixels_without_base_rebuild() {
    let viewport = (320u32, 200u32);
    let Some(LowLoadFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
    }) = low_load_fixture(viewport, LowLoadScene::Empty, 60.0)
    else {
        return;
    };
    let base = normalized_base(base, viewport);
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = crate::paint_budget::SharedFrameBudget::default();
    let _ = super::run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let base_pixels = super::read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let baseline = state.perf_snapshot();
    let input_positions = [0u32, 30, 60, 90, 120, 90, 60, 30];
    let mut previous: Option<(u32, u32)> = None;
    for (seq, &tick) in input_positions.iter().enumerate() {
        let overlay = renderer
            .prepare_immediate_note_overlay(&base, viewport, |out| {
                yinhe_wgpu::build_ghost_note(out, tick, tick + 10, 60, 0, 100, false);
            })
            .expect("每次 Ghost 输入都应生成即时叠加层");
        let stats = renderer
            .immediate_overlay_upload_stats()
            .expect("即时叠加上传统计");
        assert_eq!(stats.instances, 1);
        assert_eq!(
            stats.write_bytes,
            std::mem::size_of::<yinhe_wgpu::NoteInstance>() as u64,
            "单音符 Ghost 每次只写 12B 实例"
        );
        let shown = copy_and_composite_overlay(
            &device,
            &queue,
            render_ctx.front_texture(),
            wgpu_state.target_format,
            viewport,
            &overlay,
        );
        let center = ghost_center_pixel(&base, tick, 60, base.pixels_per_tick);
        let px = shown[(center.1 * viewport.0 + center.0) as usize];
        assert!(
            px[0] > px[1] && px[0] > px[2],
            "第 {seq} 次输入当帧应显示在新位置，实际 {px:?}"
        );
        if let Some((old_x, old_y)) = previous
            && (old_x, old_y) != center
        {
            assert_eq!(
                shown[(old_y * viewport.0 + old_x) as usize],
                base_pixels[(old_y * viewport.0 + old_x) as usize],
                "第 {seq} 次输入后旧位置不得残影"
            );
        }
        previous = Some(center);
        let snap = state.perf_snapshot();
        assert_eq!(snap.full_redraws, baseline.full_redraws);
        assert_eq!(snap.texture_updates, baseline.texture_updates);
        assert_eq!(snap.task_cancellations, baseline.task_cancellations);
        assert_eq!(snap.progressive_starts, baseline.progressive_starts);
    }
}

#[test]
fn immediate_ghost_renders_while_gpu_busy_and_under_zoom_and_lod() {
    let viewport = (320u32, 200u32);
    let Some(LowLoadFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
    }) = low_load_fixture(viewport, LowLoadScene::Empty, 60.0)
    else {
        return;
    };
    let base = normalized_base(base, viewport);
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = crate::paint_budget::SharedFrameBudget::default();
    let _ = super::run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    // 模拟底图仍有慢 GPU 提交在途：即时叠加不等待它。
    let fake_done = std::sync::Arc::new(AtomicBool::new(false));
    state.in_flight = Some(InFlight {
        done: std::sync::Arc::clone(&fake_done),
        done_at: std::sync::Arc::new(std::sync::Mutex::new(None)),
        started: std::time::Instant::now(),
        chunks: 1,
        update_budget: false,
        waited_frames: 0,
    });
    let ghost_upload =
        |renderer: &mut yinhe_wgpu::InstanceRenderer, uniforms: &Uniforms, viewport: (u32, u32)| {
            renderer.prepare_immediate_note_overlay(uniforms, viewport, |out| {
                yinhe_wgpu::build_ghost_note(out, 50, 100, 60, 0, 100, false);
            })
        };
    let busy_overlay =
        ghost_upload(&mut renderer, &base, viewport).expect("底图 GPU 忙时 Ghost 仍须可绘制");
    let shown = copy_and_composite_overlay(
        &device,
        &queue,
        render_ctx.front_texture(),
        wgpu_state.target_format,
        viewport,
        &busy_overlay,
    );
    let center = ghost_center_pixel(&base, 50, 60, base.pixels_per_tick);
    let px = shown[(center.1 * viewport.0 + center.0) as usize];
    assert!(px[0] > px[1] && px[0] > px[2], "慢 GPU 下 Ghost 也应显示");

    // 缩放视图变化后按新 uniforms 定位，而不是等待底图重绘。
    renderer.set_lod_enabled(true);
    let mut zoomed = base;
    zoomed.pixels_per_tick *= 1.5;
    let zoomed_overlay =
        ghost_upload(&mut renderer, &zoomed, viewport).expect("缩放中 Ghost 仍须可绘制");
    let shown_zoom = copy_and_composite_overlay(
        &device,
        &queue,
        render_ctx.front_texture(),
        wgpu_state.target_format,
        viewport,
        &zoomed_overlay,
    );
    let zoom_center = ghost_center_pixel(&zoomed, 50, 60, zoomed.pixels_per_tick);
    let zpx = shown_zoom[(zoom_center.1 * viewport.0 + zoom_center.0) as usize];
    assert!(
        zpx[0] > zpx[1] && zpx[0] > zpx[2],
        "缩放后 Ghost 应按当前视口坐标对齐，实际 {zpx:?}"
    );
    // 同时滚动后仍按最新 uniforms 定位（无需底图重绘）。
    zoomed.scroll_x = 20.0;
    let scrolled_overlay =
        ghost_upload(&mut renderer, &zoomed, viewport).expect("滚动中 Ghost 仍须可绘制");
    let shown_scrolled = copy_and_composite_overlay(
        &device,
        &queue,
        render_ctx.front_texture(),
        wgpu_state.target_format,
        viewport,
        &scrolled_overlay,
    );
    let scroll_center = ghost_center_pixel(&zoomed, 50, 60, zoomed.pixels_per_tick);
    let spx = shown_scrolled[(scroll_center.1 * viewport.0 + scroll_center.0) as usize];
    assert!(
        spx[0] > spx[1] && spx[0] > spx[2],
        "滚动后 Ghost 应与底图同一 uniforms 对齐，实际 {spx:?}"
    );
    assert!(state.has_in_flight(), "底图在途状态不应被即时叠加消费");
}

/// 集成回归：生产 `upload_and_prepare` 中 Ghost/擦除/悬停只更新即时叠加层，
/// 不改内容版本、不触发底图重绘或取消渐进任务。
#[test]
fn ghost_changes_do_not_touch_base_version_or_work() {
    use crate::piano_view::gpu::{GpuPrepared, upload_and_prepare};
    use crate::piano_view::gpu_upload::UploadSyncState;
    use crate::render_context::RenderContext;
    use std::collections::HashSet;
    use yinhe_types::{HiddenNotes, PianoRollView};

    let viewport = (320u32, 200u32);
    let Some(wgpu_state) = super::headless_render_state() else {
        return;
    };
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut renderer =
        yinhe_wgpu::InstanceRenderer::new(device.clone(), queue.clone(), wgpu_state.target_format);
    let mut ctx = RenderContext::from_render_state(wgpu_state.clone(), viewport.0, viewport.1);
    let mut progressive = ProgressiveState::default();
    let mut note_cache = yinhe_wgpu::NoteLayerCache::new(1);
    let mut upload_sync = UploadSyncState::default();
    let mut pending_deltas = Vec::new();
    let midi = yinhe_test_helpers::make_midi(vec![
        (60, 10, 160, 0, 100),
        (62, 40, 220, 1, 90),
        (64, 80, 240, 0, 80),
    ]);
    let view = PianoRollView {
        key_height: 10.0,
        viewport_h: viewport.1 as f32,
        base: yinhe_types::TimelineViewBase {
            pixels_per_tick: 2.0,
            scroll_x: 0.0,
            scroll_y: 620.0,
            left_panel_width: 60.0,
            dirty: true,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        ..Default::default()
    };
    let selected = yinhe_core::Selection::default();
    let track_visible = [true, true];
    let track_selected = HashSet::new();
    let hidden = HiddenNotes::default();
    let track_colors = [[0.85f32, 0.25, 0.2, 1.0], [0.25, 0.75, 0.35, 1.0]];
    let exclude_table: [[u32; 2]; 0] = [];
    let note_revisions = [0u64; yinhe_types::KEY_COUNT];
    let tv_hash = yinhe_wgpu::hash_bools(&track_visible);
    let frame = |r: &mut yinhe_wgpu::InstanceRenderer,
                 c: &mut RenderContext,
                 p: &mut ProgressiveState,
                 n: &mut yinhe_wgpu::NoteLayerCache,
                 u: &mut UploadSyncState,
                 d: &mut Vec<yinhe_editor_core::history::NoteDelta>,
                 ghost: &[(u32, u32, u8, u16, u8)],
                 ghost_selected: bool,
                 erase: &[(u32, u32, u8, u16)],
                 hover: Option<crate::piano_view::automation_panel::VelocityHoverNote>|
     -> GpuPrepared {
        let mut prep = None;
        upload_and_prepare(
            r,
            n,
            c,
            p,
            None,
            &view,
            Some(&midi),
            None,
            &selected,
            &track_visible,
            &track_selected,
            None,
            &hidden,
            &track_colors,
            1,
            1,
            0,
            tv_hash,
            0,
            &note_revisions,
            d,
            u,
            ghost,
            ghost_selected,
            erase,
            hover,
            &exclude_table,
            0,
            0,
            viewport.0,
            viewport.1,
            viewport.0,
            viewport.1,
            viewport,
            0.0,
            false,
            0,
            0.75,
            true,
            false,
            false,
            None,
            false,
            &mut prep,
        )
    };
    let first = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &mut pending_deltas,
        &[],
        false,
        &[],
        None,
    );
    assert!(first.cull_ready, "初始底图应建立 GPU cull");
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let _ = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &mut pending_deltas,
        &[],
        false,
        &[],
        None,
    );
    let baseline = progressive.perf_snapshot();
    assert_eq!(baseline.full_redraws, 1, "初始底图一次整帧");

    let ghost = [(100u32, 150u32, 60u8, 0u16, 100u8)];
    let prepared = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &mut pending_deltas,
        &ghost,
        false,
        &[],
        None,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(
        prepared.ghost_overlay.is_some(),
        "Ghost 应进入最终合成即时叠加层"
    );
    let stats = renderer
        .immediate_overlay_upload_stats()
        .expect("叠加层上传统计");
    assert_eq!(stats.instances, 1);
    let after_ghost = progressive.perf_snapshot();
    assert_eq!(after_ghost.full_redraws, baseline.full_redraws);
    assert_eq!(after_ghost.texture_updates, baseline.texture_updates);
    assert_eq!(after_ghost.progressive_starts, baseline.progressive_starts);
    assert_eq!(after_ghost.task_cancellations, baseline.task_cancellations);
    assert!(
        !progressive.has_in_flight(),
        "Ghost 变化不应提交底图 GPU 工作"
    );

    // 仅擦除预览/力度悬停变化同样不触底图。
    let erase = [(40u32, 80u32, 62u8, 1u16)];
    let prepared = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &mut pending_deltas,
        &[],
        false,
        &erase,
        None,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(prepared.ghost_overlay.is_some());
    let after_erase = progressive.perf_snapshot();
    assert_eq!(after_erase.full_redraws, baseline.full_redraws);
    assert_eq!(after_erase.texture_updates, baseline.texture_updates);
    let hover = crate::piano_view::automation_panel::VelocityHoverNote {
        id: 1,
        track: 1,
        key: 62,
        start_tick: 40,
        end_tick: 80,
        velocity: 90,
    };
    let prepared = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &mut pending_deltas,
        &[],
        false,
        &[],
        Some(hover),
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(prepared.ghost_overlay.is_some());
    let after_hover = progressive.perf_snapshot();
    assert_eq!(after_hover.full_redraws, baseline.full_redraws);
    assert_eq!(after_hover.texture_updates, baseline.texture_updates);
}

/// LOD Summary 底图上 Ghost 仍由即时叠加层按当前视口绘制。
#[test]
fn immediate_ghost_aligns_over_lod_summary_base() {
    let viewport = (320u32, 200u32);
    let Some((wgpu_state, mut renderer, mut render_ctx, base)) =
        super::partial_refresh::summary_fixture(viewport)
    else {
        return;
    };
    let mut base = base;
    base.height = viewport.1 as f32;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = crate::paint_budget::SharedFrameBudget::default();
    let _ = super::run_progressive_frame_sig(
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
    assert!(
        matches!(
            state.front.as_ref().expect("摘要底图").quality,
            RenderedQuality::Summary(_)
        ),
        "底图应处于 LOD 摘要层"
    );
    let base_pixels = super::read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let overlay = renderer
        .prepare_immediate_note_overlay(&base, viewport, |out| {
            yinhe_wgpu::build_ghost_note(out, 100_000, 200_000, 50, 0, 100, false);
        })
        .expect("摘要底图上仍应有 Ghost 叠加层");
    let shown = super::immediate_ghost::copy_and_composite_overlay(
        &device,
        &queue,
        render_ctx.front_texture(),
        wgpu_state.target_format,
        viewport,
        &overlay,
    );
    let center =
        super::immediate_ghost::ghost_center_pixel(&base, 100_000, 50, base.pixels_per_tick);
    let px = shown[(center.1 * viewport.0 + center.0) as usize];
    let base_px = base_pixels[(center.1 * viewport.0 + center.0) as usize];
    assert_ne!(px, base_px, "LOD 摘要底图上 Ghost 必须实际绘制");
}

#[test]
fn immediate_ghost_group_upload_reports_workload_and_draws() {
    let viewport = (320u32, 200u32);
    let Some(LowLoadFixture {
        wgpu_state,
        mut renderer,
        render_ctx,
        base,
    }) = low_load_fixture(viewport, LowLoadScene::Empty, 60.0)
    else {
        return;
    };
    let base = normalized_base(base, viewport);
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let count = 3000usize;
    let overlay = renderer
        .prepare_immediate_note_overlay(&base, viewport, |out| {
            out.reserve(count);
            for i in 0..count {
                yinhe_wgpu::build_ghost_note(
                    out,
                    30 + (i % 20) as u32,
                    60 + (i % 20) as u32,
                    60 + (i % 8) as u8,
                    0,
                    100,
                    true,
                );
            }
        })
        .expect("群组 Ghost 应生成叠加快照");
    let stats = renderer
        .immediate_overlay_upload_stats()
        .expect("应记录即时叠加层上传统计");
    assert_eq!(stats.instances, count);
    assert_eq!(
        stats.prepared_bytes,
        (count * std::mem::size_of::<yinhe_wgpu::NoteInstance>()) as u64
    );
    assert!(stats.write_bytes > 0, "群组 Ghost 应实际写入 GPU 实例缓冲");
    let shown = copy_and_composite_overlay(
        &device,
        &queue,
        render_ctx.front_texture(),
        wgpu_state.target_format,
        viewport,
        &overlay,
    );
    let center = ghost_center_pixel(&base, 30, 60, base.pixels_per_tick);
    let px = shown[(center.1 * viewport.0 + center.0) as usize];
    assert_ne!(px, [0, 0, 0, 0], "群组 Ghost 应实际绘制");
}
