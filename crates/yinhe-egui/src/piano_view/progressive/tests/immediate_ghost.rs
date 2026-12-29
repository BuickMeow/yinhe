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
        .prepare_immediate_note_overlay(&base, viewport, (0, 0), |out| {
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
        .prepare_immediate_note_overlay(&base, viewport, (0, 0), |out| {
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
            .prepare_immediate_note_overlay(&base, viewport, (0, 0), |_| {})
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

/// 生产 painter → egui-wgpu PaintCallback → 最终颜色附件：
/// 不同 DPI、非整数/非零 viewport 下 Ghost 仍位于底图对应位置且不越界。
#[test]
fn immediate_ghost_callback_viewport_matches_dpi_and_offset() {
    struct GhostCallbackApp {
        overlay: yinhe_wgpu::ImmediateNoteOverlay,
        rect: egui::Rect,
    }
    impl eframe::App for GhostCallbackApp {
        fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
            let painter = ui.painter();
            painter.rect_filled(ui.max_rect(), 0.0, egui::Color32::from_rgb(10, 20, 30));
            crate::piano_view::immediate_overlay::paint(painter, self.rect, &self.overlay);
        }
    }

    let screen = egui::vec2(640.0, 480.0);
    let rect = egui::Rect::from_min_max(egui::pos2(137.25, 91.5), egui::pos2(457.25, 291.5));
    for ppp in [1.0f32, 1.25, 2.0] {
        let left = (rect.min.x * ppp).round();
        let top = (rect.min.y * ppp).round();
        let right = (rect.max.x * ppp).round();
        let bottom = (rect.max.y * ppp).round();
        let origin = (left.max(0.0) as u32, top.max(0.0) as u32);
        let viewport_px = (
            (right - left).max(1.0) as u32,
            (bottom - top).max(1.0) as u32,
        );
        let mut harness = egui_kittest::Harness::builder()
            .wgpu()
            .with_size(screen)
            .with_pixels_per_point(ppp)
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_eframe(|cc| {
                let wgpu_state = cc
                    .wgpu_render_state
                    .as_ref()
                    .expect("kittest wgpu render state");
                let mut renderer = yinhe_wgpu::InstanceRenderer::new(
                    wgpu_state.device.clone(),
                    wgpu_state.queue.clone(),
                    wgpu_state.target_format,
                );
                renderer.upload_track_colors(&[[1.0, 0.2, 0.1, 1.0]]);
                let mut uniforms = Uniforms {
                    width: rect.width(),
                    height: rect.height(),
                    pixels_per_tick: 2.0,
                    key_height: 20.0,
                    mode: 1,
                    track_count: 1,
                    scroll_y: 1300.0,
                    key_count: 128,
                    row_count: 128,
                    ..Default::default()
                };
                uniforms.keyboard_width = 0.0;
                let overlay = renderer
                    .prepare_immediate_note_overlay(&uniforms, viewport_px, origin, |out| {
                        yinhe_wgpu::build_ghost_note(out, 50, 100, 60, 0, 100, false);
                    })
                    .expect("Ghost 应生成即时叠加层");
                GhostCallbackApp { overlay, rect }
            });
        for _ in 0..4 {
            harness.step();
        }
        let image = harness
            .render()
            .expect("egui_wgpu 渲染生产 PaintCallback 失败");
        let w = image.width();
        let h = image.height();
        assert!(w > 0 && h > 0);
        let bg = image.get_pixel(0, 0).0;
        let local_center_x = 50.0 * 2.0 + 4.0;
        let local_center_y = (127.0 - 60.0) * 20.0 - 1300.0 + 10.0;
        let sx = viewport_px.0 as f32 / rect.width();
        let sy = viewport_px.1 as f32 / rect.height();
        let expected_x = (origin.0 as f32 + local_center_x * sx).round() as u32;
        let expected_y = (origin.1 as f32 + local_center_y * sy).round() as u32;
        let mut found_center = false;
        for dy in -2..=2 {
            for dx in -2..=2 {
                let x = (expected_x as i32 + dx).clamp(0, w as i32 - 1) as u32;
                let y = (expected_y as i32 + dy).clamp(0, h as i32 - 1) as u32;
                let p = image.get_pixel(x, y).0;
                if p[0] > p[1] && p[0] > p[2] {
                    found_center = true;
                }
            }
        }
        assert!(
            found_center,
            "ppp={ppp} 非零 viewport 中心附近应显示红色 Ghost，期望约 ({expected_x},{expected_y})"
        );
        let mut visible = 0usize;
        for y in 0..h {
            for x in 0..w {
                let p = image.get_pixel(x, y).0;
                let red_dominant = p[0] > p[1] && p[0] > p[2];
                if red_dominant {
                    visible += 1;
                    let in_viewport = x >= origin.0
                        && x < origin.0 + viewport_px.0
                        && y >= origin.1
                        && y < origin.1 + viewport_px.1;
                    assert!(
                        in_viewport,
                        "ppp={ppp} Ghost 像素 ({x},{y}) 越出调用方 viewport 范围 {origin:?}+{viewport_px:?}"
                    );
                }
            }
        }
        assert!(visible > 0, "ppp={ppp} Ghost 必须有可见像素");
        for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            assert_eq!(
                image.get_pixel(x, y).0,
                bg,
                "ppp={ppp} 视口外背景不得被改动"
            );
        }
    }
}

/// 真实 egui-wgpu 回调视口原点非零：底图在 (0,0) 渲染，Ghost 在偏移视口内合成，
/// 局部坐标必须扣除视口物理原点；再独立内缩 scissor 验证形状不漂移。
#[test]
fn immediate_ghost_renders_at_nonzero_callback_viewport() {
    let viewport = (320u32, 200u32);
    let attachment = (640u32, 480u32);
    let origin = (137u32, 91u32);
    let Some(LowLoadFixture {
        wgpu_state,
        mut renderer,
        base,
        ..
    }) = low_load_fixture(viewport, LowLoadScene::Empty, 60.0)
    else {
        return;
    };
    let base = normalized_base(base, viewport);
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let format = wgpu_state.target_format;
    let clear = wgpu::Color {
        r: 0.1,
        g: 0.2,
        b: 0.3,
        a: 1.0,
    };
    let render_offset = |origin: (u32, u32),
                         target_size: (u32, u32),
                         viewport_rect: (u32, u32),
                         scissor: Option<(u32, u32, u32, u32)>,
                         overlay: &yinhe_wgpu::ImmediateNoteOverlay|
     -> Vec<[u8; 4]> {
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ghost_offset_target"),
            size: wgpu::Extent3d {
                width: target_size.0,
                height: target_size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ghost_offset_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_viewport(
                origin.0 as f32,
                origin.1 as f32,
                viewport_rect.0 as f32,
                viewport_rect.1 as f32,
                0.0,
                1.0,
            );
            let sc = scissor.unwrap_or((0, 0, target_size.0, target_size.1));
            pass.set_scissor_rect(sc.0, sc.1, sc.2, sc.3);
            overlay.paint(&mut pass);
        }
        queue.submit([enc.finish()]);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        super::read_rgba(&device, &queue, &target, target_size.0, target_size.1)
    };

    let reference_overlay = renderer
        .prepare_immediate_note_overlay(&base, viewport, (0, 0), |out| {
            yinhe_wgpu::build_ghost_note(out, 50, 100, 60, 0, 100, false);
        })
        .expect("参考 Ghost 应生成即时叠加层");
    let reference = render_offset((0, 0), viewport, viewport, None, &reference_overlay);
    let center = ghost_center_pixel(&base, 50, 60, base.pixels_per_tick);
    let reference_center = reference[(center.1 * viewport.0 + center.0) as usize];
    let reference_bg = reference[0];

    let overlay = renderer
        .prepare_immediate_note_overlay(&base, viewport, origin, |out| {
            yinhe_wgpu::build_ghost_note(out, 50, 100, 60, 0, 100, false);
        })
        .expect("非零 viewport Ghost 应生成即时叠加层");
    let pixels = render_offset(origin, attachment, viewport, None, &overlay);
    let expected = (origin.0 + center.0, origin.1 + center.1);
    let got = pixels[(expected.1 * attachment.0 + expected.0) as usize];
    assert!(
        got[0] > got[1] && got[0] > got[2],
        "非零 viewport 中 Ghost 应显示在初始位置中心 {expected:?}，实际 {got:?}"
    );
    assert_eq!(got, reference_center, "非零 viewport 中心颜色应与参考一致");
    let mut visible = 0usize;
    for y in 0..viewport.1 {
        for x in 0..viewport.0 {
            let got_px = pixels[((origin.1 + y) * attachment.0 + origin.0 + x) as usize];
            assert_eq!(
                got_px,
                reference[(y * viewport.0 + x) as usize],
                "偏移 viewport 裁出的完整图像必须与 (0,0) 参考逐像素一致，首个差异在局部 ({x},{y})"
            );
            if got_px != reference_bg {
                visible += 1;
            }
        }
    }
    assert!(visible > 0, "Ghost 必须有非空可见面积");
    assert_eq!(
        pixels[(origin.1 * attachment.0 + origin.0 - 1) as usize],
        pixels[0],
        "viewport 左外侧不得被 Ghost 污染"
    );

    // 独立内缩 scissor：可见部分保持原位置，scissor 外保持背景。
    let inset = (origin.0 + 20, origin.1 + 10, 260, 160);
    let clipped = render_offset(origin, attachment, viewport, Some(inset), &overlay);
    for y in 0..viewport.1 {
        for x in 0..viewport.0 {
            let px = pixels[((origin.1 + y) * attachment.0 + origin.0 + x) as usize];
            let clipped_px = clipped[((origin.1 + y) * attachment.0 + origin.0 + x) as usize];
            let in_scissor = (20..280).contains(&x) && (10..170).contains(&y);
            if in_scissor {
                assert_eq!(clipped_px, px, "scissor 内 ({x},{y}) 不得漂移");
            } else {
                assert_eq!(
                    clipped_px, reference_bg,
                    "scissor 外 ({x},{y}) 必须保持背景"
                );
            }
        }
    }
}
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
            .prepare_immediate_note_overlay(&base, viewport, (0, 0), |out| {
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
        timing_id: None,
        waited_frames: 0,
    });
    let ghost_upload =
        |renderer: &mut yinhe_wgpu::InstanceRenderer, uniforms: &Uniforms, viewport: (u32, u32)| {
            renderer.prepare_immediate_note_overlay(uniforms, viewport, (0, 0), |out| {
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
            ghost.to_vec(),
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
            (0, 0),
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
        .prepare_immediate_note_overlay(&base, viewport, (0, 0), |out| {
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
        .prepare_immediate_note_overlay(&base, viewport, (0, 0), |out| {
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

/// 松手交接：拖动时源音符在底图隐藏、Ghost 在目标位置；模型提交帧若 GPU
/// 仍在途，保留同一 Ghost 直到真实底图完整呈现新数据；底图追平后立即撤掉
/// Ghost，全过程无空帧、双影或残留；未被模型接受的预览（取消/提交被拒）立即丢弃。
#[test]
fn ghost_handoff_keeps_preview_until_real_base_then_drops_without_gap_or_double() {
    use crate::piano_view::gpu::upload_and_prepare;
    use crate::piano_view::gpu_upload::UploadSyncState;
    use crate::render_context::RenderContext;
    use std::collections::HashSet;
    use yinhe_types::{HiddenNoteEntry, HiddenNotes, PianoRollView};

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
    let track_colors = [[0.85f32, 0.25, 0.2, 1.0], [0.25, 0.75, 0.35, 1.0]];
    let exclude_table: [[u32; 2]; 0] = [];
    let tv_hash = yinhe_wgpu::hash_bools(&track_visible);
    let old_midi = yinhe_test_helpers::make_midi(vec![(60, 10, 40, 0, 100)]);
    let new_midi = yinhe_test_helpers::make_midi(vec![(60, 60, 90, 0, 100)]);
    let old_revs = [0u64; yinhe_types::KEY_COUNT];
    let mut new_revs = [0u64; yinhe_types::KEY_COUNT];
    new_revs[60] = 1;
    let job = yinhe_wgpu::build_render_job(
        viewport.0,
        viewport.1,
        &view,
        &selected,
        &track_colors,
        0.0,
        false,
        0,
    );
    let source_px = ghost_center_pixel(&job.uniforms, 10, 60, 2.0);
    let target_px = ghost_center_pixel(&job.uniforms, 60, 60, 2.0);
    let second_px = ghost_center_pixel(&job.uniforms, 10, 60, 2.0);
    let third_midi = yinhe_test_helpers::make_midi(vec![(60, 10, 40, 0, 100)]);
    let mut third_revs = new_revs;
    third_revs[60] = 2;
    let is_red = |p: [u8; 4]| p[0] > p[1] && p[0] > p[2];

    let mut hidden_drag = HiddenNotes::default();
    hidden_drag.insert_entry(HiddenNoteEntry::from_note(1, 60, 10, 40, 0, 100));
    let empty_hidden = HiddenNotes::default();
    let current_doc_id = std::cell::Cell::new(1u64);
    let frame = |r: &mut yinhe_wgpu::InstanceRenderer,
                 c: &mut RenderContext,
                 p: &mut ProgressiveState,
                 cache: &mut yinhe_wgpu::NoteLayerCache,
                 sync: &mut UploadSyncState,
                 midi: &dyn yinhe_types::NoteSource,
                 hidden: &HiddenNotes,
                 revs: &[u64; yinhe_types::KEY_COUNT],
                 revision: u64,
                 ghost: Vec<(u32, u32, u8, u16, u8)>|
     -> crate::piano_view::gpu::GpuPrepared {
        let mut pending = Vec::new();
        let mut prep = None;
        upload_and_prepare(
            r,
            cache,
            c,
            p,
            None,
            &view,
            Some(midi),
            None,
            &selected,
            &track_visible,
            &track_selected,
            None,
            hidden,
            &track_colors,
            revision,
            current_doc_id.get(),
            yinhe_core::note_geometry_signature(revs, None),
            tv_hash,
            0,
            revs,
            &mut pending,
            sync,
            ghost,
            true,
            &[],
            None,
            &exclude_table,
            0,
            0,
            viewport.0,
            viewport.1,
            viewport.0,
            viewport.1,
            (0, 0),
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
    let poll = || {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    };

    // 初始底图：静止帧建立 Raw 前缓冲，源音符出现。
    let _ = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &old_midi,
        &empty_hidden,
        &old_revs,
        1,
        Vec::new(),
    );
    poll();
    let _ = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &old_midi,
        &empty_hidden,
        &old_revs,
        1,
        Vec::new(),
    );
    poll();
    let base = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
    assert!(is_red(
        base[(source_px.1 * viewport.0 + source_px.0) as usize]
    ));

    // 拖动帧：同帧隐藏源音符并显示新位置 Ghost（与生产拖动帧一致）。
    let dragged = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &old_midi,
        &hidden_drag,
        &old_revs,
        1,
        vec![(60, 90, 60, 0, 100)],
    );
    poll();
    let drag_overlay = dragged.ghost_overlay.expect("拖动帧应有 Ghost 叠加层");
    let drag_display = copy_and_composite_overlay(
        &device,
        &queue,
        ctx.front_texture(),
        wgpu_state.target_format,
        viewport,
        &drag_overlay,
    );
    assert!(
        !is_red(drag_display[(source_px.1 * viewport.0 + source_px.0) as usize]),
        "拖动时源音符应已从底图隐藏"
    );
    assert!(
        is_red(drag_display[(target_px.1 * viewport.0 + target_px.0) as usize]),
        "拖动时目标位置应显示 Ghost"
    );

    // 模型提交后 GPU 仍在途：底图尚未更新，必须继续显示保留 Ghost 补位。
    let fake_done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    progressive.in_flight = Some(InFlight {
        done: std::sync::Arc::clone(&fake_done),
        done_at: std::sync::Arc::new(std::sync::Mutex::new(None)),
        started: std::time::Instant::now(),
        chunks: 1,
        update_budget: false,
        timing_id: None,
        waited_frames: 0,
    });
    let busy = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &new_midi,
        &empty_hidden,
        &new_revs,
        2,
        Vec::new(),
    );
    let busy_overlay = busy
        .ghost_overlay
        .expect("底图未更新且模型已接受 Ghost 时应保留叠加层");
    let busy_display = copy_and_composite_overlay(
        &device,
        &queue,
        ctx.front_texture(),
        wgpu_state.target_format,
        viewport,
        &busy_overlay,
    );
    assert!(
        !is_red(busy_display[(source_px.1 * viewport.0 + source_px.0) as usize]),
        "在途帧源位置不得出现旧音符双影"
    );
    assert!(
        is_red(busy_display[(target_px.1 * viewport.0 + target_px.0) as usize]),
        "在途帧目标位置不得出现空帧"
    );

    // GPU 空闲后真实底图提交：同一帧立即撤掉 Ghost，由真实音符接管。
    progressive.in_flight = None;
    let settled = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &new_midi,
        &empty_hidden,
        &new_revs,
        2,
        Vec::new(),
    );
    poll();
    assert!(
        settled.ghost_overlay.is_none(),
        "真实底图追平后必须立即撤掉 Ghost"
    );
    let settled_base = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
    assert!(
        !is_red(settled_base[(source_px.1 * viewport.0 + source_px.0) as usize]),
        "交接后源位置不得有残留"
    );
    assert!(
        is_red(settled_base[(target_px.1 * viewport.0 + target_px.0) as usize]),
        "交接后目标位置须由真实底图音符接管"
    );

    // 未被模型接受的预览（取消或被重叠规则拒绝）必须立即丢弃，不残留在底图上。
    let preview = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &new_midi,
        &empty_hidden,
        &new_revs,
        2,
        vec![(100, 130, 60, 0, 100)],
    );
    assert!(preview.ghost_overlay.is_some(), "取消前应有预览");
    let canceled = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &new_midi,
        &empty_hidden,
        &new_revs,
        2,
        Vec::new(),
    );
    poll();
    assert!(
        canceled.ghost_overlay.is_none(),
        "模型不存在的预览不得作为交接 Ghost 残留"
    );

    // Undo：模型回到原位置后保留 Ghost 必须失效，底图恢复旧音符且目标位置无残留。
    let undone = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &old_midi,
        &empty_hidden,
        &old_revs,
        3,
        Vec::new(),
    );
    poll();
    assert!(undone.ghost_overlay.is_none());
    let base = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
    assert!(is_red(
        base[(source_px.1 * viewport.0 + source_px.0) as usize]
    ));
    assert!(!is_red(
        base[(target_px.1 * viewport.0 + target_px.0) as usize]
    ));
    // Redo 回到新位置，底图精确且无 Ghost。
    let redone = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &new_midi,
        &empty_hidden,
        &new_revs,
        4,
        Vec::new(),
    );
    poll();
    assert!(redone.ghost_overlay.is_none());
    let base = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
    assert!(is_red(
        base[(target_px.1 * viewport.0 + target_px.0) as usize]
    ));

    // 取消（源音符已隐藏进底图）：预览不属于模型，取消帧立即丢弃 Ghost 并恢复源音符。
    let mut hidden_new = HiddenNotes::default();
    hidden_new.insert_entry(HiddenNoteEntry::from_note(1, 60, 60, 90, 0, 100));
    let drag_again = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &new_midi,
        &hidden_new,
        &new_revs,
        4,
        vec![(10, 40, 60, 0, 100)],
    );
    poll();
    assert!(drag_again.ghost_overlay.is_some());
    let canceled_hidden = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &new_midi,
        &empty_hidden,
        &new_revs,
        4,
        Vec::new(),
    );
    poll();
    assert!(canceled_hidden.ghost_overlay.is_none());
    let base = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
    assert!(is_red(
        base[(target_px.1 * viewport.0 + target_px.0) as usize]
    ));
    assert!(!is_red(
        base[(second_px.1 * viewport.0 + second_px.0) as usize]
    ));

    // 连续手势：第二次拖动提交，交接旧预览不得覆盖新预览，底图最终只留最新位置。
    let _ = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &new_midi,
        &hidden_new,
        &new_revs,
        4,
        vec![(10, 40, 60, 0, 100)],
    );
    let committed = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &third_midi,
        &empty_hidden,
        &third_revs,
        5,
        Vec::new(),
    );
    let committed_display = match committed.ghost_overlay.as_ref() {
        Some(overlay) => copy_and_composite_overlay(
            &device,
            &queue,
            ctx.front_texture(),
            wgpu_state.target_format,
            viewport,
            overlay,
        ),
        None => read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1),
    };
    assert!(
        is_red(committed_display[(second_px.1 * viewport.0 + second_px.0) as usize]),
        "连续手势提交首帧不得空帧"
    );
    assert!(
        !is_red(committed_display[(target_px.1 * viewport.0 + target_px.0) as usize]),
        "连续手势提交首帧不得残留旧位置双影"
    );
    poll();
    let committed_settled = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &third_midi,
        &empty_hidden,
        &third_revs,
        5,
        Vec::new(),
    );
    poll();
    assert!(committed_settled.ghost_overlay.is_none());
    let base = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
    assert!(is_red(
        base[(second_px.1 * viewport.0 + second_px.0) as usize]
    ));
    assert!(!is_red(
        base[(target_px.1 * viewport.0 + target_px.0) as usize]
    ));

    // 切页：预览尚未交接时切换文档，保留 Ghost 必须立即清空，不污染新文档画面。
    let _ = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &third_midi,
        &empty_hidden,
        &third_revs,
        5,
        vec![(20, 30, 60, 0, 100)],
    );
    current_doc_id.set(2);
    let switched = frame(
        &mut renderer,
        &mut ctx,
        &mut progressive,
        &mut note_cache,
        &mut upload_sync,
        &third_midi,
        &empty_hidden,
        &third_revs,
        5,
        Vec::new(),
    );
    poll();
    assert!(switched.ghost_overlay.is_none());
    assert!(progressive.ghost_handoff().is_none());
}
