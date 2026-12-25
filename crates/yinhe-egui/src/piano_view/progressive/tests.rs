//! PR 渐进调度纯逻辑回归测试。

use super::placement::{TexturePlacement, ViewParams, texture_placement};
use super::*;
use yinhe_wgpu::Uniforms;

impl ProgressiveState {
    /// 测试辅助：填充 3 个极慢完整帧样本，使整帧预测确定超预算。
    fn force_full_gpu_estimate_over_budget(&mut self) {
        self.record_full_gpu_ms(100_000.0, 1000);
        self.record_full_gpu_ms(100_000.0, 1000);
        self.record_full_gpu_ms(100_000.0, 1000);
    }
}

fn uniforms(
    orientation: u32,
    ppu: f32,
    scroll_x: f32,
    scroll_y: f32,
    key_height: f32,
    tick_origin: u32,
) -> Uniforms {
    Uniforms {
        width: 800.0,
        height: 600.0,
        scroll_x,
        scroll_y,
        pixels_per_tick: ppu,
        key_height,
        keyboard_width: 60.0,
        tick_origin,
        orientation,
        mode: 1,
        key_count: 128,
        key_offset: 0,
        row_count: 128,
        ..Default::default()
    }
}

fn placement(old: &Uniforms, new: &Uniforms) -> TexturePlacement {
    texture_placement(
        &ViewParams::from_uniforms(old),
        &ViewParams::from_uniforms(new),
        (1.0, 1.0),
    )
    .expect("compatible layout")
}

#[test]
fn identity_view_maps_texture_to_itself() {
    let u = uniforms(0, 0.1, 0.0, 120.0, 12.0, 0);
    let p = placement(&u, &u);
    assert!((p.min_x).abs() < 1e-4);
    assert!((p.min_y).abs() < 1e-4);
    assert!((p.size_x - 800.0).abs() < 1e-3);
    assert!((p.size_y - 600.0).abs() < 1e-3);
}

fn piece_bounds(p: &TexturePlacement) -> (f32, f32, f32, f32) {
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let pieces = p.pieces(rect);
    let min_x = pieces
        .iter()
        .map(|(d, _)| d.min.x)
        .fold(f32::INFINITY, f32::min);
    let max_x = pieces
        .iter()
        .map(|(d, _)| d.max.x)
        .fold(f32::NEG_INFINITY, f32::max);
    let min_y = pieces
        .iter()
        .map(|(d, _)| d.min.y)
        .fold(f32::INFINITY, f32::min);
    let max_y = pieces
        .iter()
        .map(|(d, _)| d.max.y)
        .fold(f32::NEG_INFINITY, f32::max);
    (min_x, max_x, min_y, max_y)
}

#[test]
fn horizontal_pan_shifts_texture_without_rescaling() {
    let old = uniforms(0, 0.1, 10.0, 120.0, 12.0, 0);
    let new = uniforms(0, 0.1, 60.0, 120.0, 12.0, 0);
    let p = placement(&old, &new);
    // 视口右移 50px：旧内容向左贴 50px。
    assert!((p.min_x + 50.0).abs() < 1e-3);
    assert!((p.min_y).abs() < 1e-3);
    assert!((p.size_x - 800.0).abs() < 1e-3);
    assert!((p.size_y - 600.0).abs() < 1e-3);
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let pieces = p.pieces(rect);
    // 只铺音乐内容区：左侧 60px 键盘列不参与，右侧缺失区按最后一列音乐内容 Clamp。
    let (min_x, max_x, min_y, max_y) = piece_bounds(&p);
    assert!((min_x - 60.0).abs() < 0.2, "min_x={min_x}");
    assert!((max_x - 800.0).abs() < 0.2);
    assert!((min_y - 0.0).abs() < 0.2);
    assert!((max_y - 600.0).abs() < 0.2);
    let right_clamp = pieces
        .iter()
        .find(|(d, uv)| d.max.x > 799.0 && uv.width().abs() < 1e-5)
        .expect("右侧应钳制到末列有效音乐像素");
    assert!((right_clamp.1.min.x - 1.0).abs() < 1e-4);
    for (_, uv) in &pieces {
        assert!(uv.min.x >= -1e-5 && uv.max.x <= 1.0 + 1e-5);
        assert!(uv.min.y >= -1e-5 && uv.max.y <= 1.0 + 1e-5);
    }
}

#[test]
fn pan_left_and_vertical_pan_extend_clamped_edges() {
    let old = uniforms(0, 0.1, 60.0, 120.0, 12.0, 0);
    let new = uniforms(0, 0.1, 10.0, 170.0, 12.0, 0);
    let p = placement(&old, &new);
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let pieces = p.pieces(rect);
    let left_clamp = pieces
        .iter()
        .find(|(d, uv)| d.min.x < 61.0 && uv.width().abs() < 1e-5)
        .expect("左侧空白进入音乐区时应钳制到首列有效音乐内容");
    assert!((left_clamp.1.min.x - 60.0 / 800.0).abs() < 1e-4);
    let bottom_clamp = pieces
        .iter()
        .find(|(d, uv)| d.max.y > 599.0 && uv.height().abs() < 1e-5)
        .expect("底部应钳制到末行有效音乐内容");
    assert!((bottom_clamp.1.min.y - 1.0).abs() < 1e-4);
    let (min_x, max_x, min_y, max_y) = piece_bounds(&p);
    assert!((min_x - 60.0).abs() < 0.2);
    assert!((max_x - 800.0).abs() < 0.2);
    assert!((min_y - 0.0).abs() < 0.2);
    assert!((max_y - 600.0).abs() < 0.2);
    for (_, uv) in &pieces {
        assert!(uv.min.x >= -1e-5 && uv.max.x <= 1.0 + 1e-5);
        assert!(uv.min.y >= -1e-5 && uv.max.y <= 1.0 + 1e-5);
    }
}

#[test]
fn pieces_clamp_within_uv_max_without_sampling_outside_capture() {
    let old = uniforms(0, 0.1, 10.0, 120.0, 12.0, 0);
    let new = uniforms(0, 0.1, 60.0, 120.0, 12.0, 0);
    let mut p = placement(&old, &new);
    p.uv_max_x = 0.75;
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let pieces = p.pieces(rect);
    assert!(!pieces.is_empty());
    for (_, uv) in &pieces {
        assert!(uv.min.x >= -1e-5 && uv.max.x <= 0.75 + 1e-5);
        assert!(uv.min.y >= -1e-5 && uv.max.y <= 1.0 + 1e-5);
    }
    let right_clamp = pieces
        .iter()
        .find(|(d, uv)| d.max.x > 799.0 && uv.width().abs() < 1e-5)
        .expect("右侧边缘钳制片段");
    assert!((right_clamp.1.min.x - 0.75).abs() < 1e-4);
}

#[test]
fn horizontal_zoom_scales_around_anchor_with_origin_switch() {
    // 模拟 split_time_scroll 切换整数原点：old 0.1ppu/scroll 0 → new 0.2ppu/scroll 100
    // 即新视口原点 tick=500、相对滚动 0，tick=0 的屏幕位置从 60 变到 -40。
    let old = uniforms(0, 0.1, 0.0, 0.0, 12.0, 0);
    let new = uniforms(0, 0.2, 0.0, 0.0, 12.0, 500);
    let p = placement(&old, &new);
    assert!((p.min_x - (-60.0 - 100.0)).abs() < 1e-2);
    assert!((p.size_x - 1600.0).abs() < 1e-2);
    // 新旧 y 映射均无偏移。
    assert!(p.min_y.abs() < 1e-3);
}

#[test]
fn vertical_axes_swap_roles() {
    let old = uniforms(1, 0.1, 20.0, 30.0, 12.0, 0);
    let new = uniforms(1, 0.2, 44.0, 30.0, 18.0, 100);
    let p = placement(&old, &new);
    // pitch x：old.x = row*12-20；new.x = row*18-44 = 1.5*old.x + 1.5*20 - 44
    assert!((p.min_x - (30.0 - 44.0)).abs() < 1e-3);
    assert!((p.size_x - 1200.0).abs() < 1e-3);
    // time y：old.y = tick*0.1 - 30；new.y = (tick-100)*0.2 - 30 = 2*old.y + 2*30 - 20 - 30
    assert!((p.min_y - (60.0 - 20.0 - 30.0)).abs() < 1.0);
    assert!((p.size_y - 1200.0).abs() < 1e-2);
}

#[test]
fn incompatible_layout_or_orientation_is_rejected() {
    let old = uniforms(0, 0.1, 0.0, 0.0, 12.0, 0);
    let mut vertical = old;
    vertical.orientation = 1;
    assert!(
        texture_placement(
            &ViewParams::from_uniforms(&old),
            &ViewParams::from_uniforms(&vertical),
            (1.0, 1.0)
        )
        .is_none()
    );
    let mut folded = old;
    folded.layout_hash ^= 1;
    assert!(
        texture_placement(
            &ViewParams::from_uniforms(&old),
            &ViewParams::from_uniforms(&folded),
            (1.0, 1.0)
        )
        .is_none()
    );
    let mut bad_ppu = old;
    bad_ppu.pixels_per_tick = 0.0;
    assert!(
        texture_placement(
            &ViewParams::from_uniforms(&old),
            &ViewParams::from_uniforms(&bad_ppu),
            (1.0, 1.0)
        )
        .is_none()
    );
}

#[test]
fn tick_window_overlap_cancels_only_when_old_job_left_screen() {
    let old = uniforms(0, 0.1, 0.0, 0.0, 12.0, 0);
    let mut moved = old;
    moved.scroll_x = 100.0;
    assert!(tick_spans_overlap(&old, &moved), "小幅平移仍应保留锚定任务");
    let mut far = old;
    far.scroll_x = 100_000.0; // 10 万 tick 之外，窗口无交集
    assert!(!tick_spans_overlap(&old, &far), "旧视口完全离开屏幕应取消");
    let mut vertical_old = uniforms(1, 0.1, 0.0, 0.0, 12.0, 0);
    vertical_old.height = 600.0;
    let mut vertical_new = vertical_old;
    vertical_new.scroll_y = 120.0;
    assert!(tick_spans_overlap(&vertical_old, &vertical_new));
    vertical_new.scroll_y = 1_000_000.0;
    assert!(!tick_spans_overlap(&vertical_old, &vertical_new));
}

#[test]
fn content_signature_changes_when_appearance_changes_but_not_on_pan() {
    let base = uniforms(0, 0.1, 0.0, 100.0, 12.0, 0);
    let mut a = ContentSignature::new();
    a.uniforms_content(&base);
    let mut b = ContentSignature::new();
    let mut panned = base;
    panned.scroll_x = 55.0;
    panned.scroll_y = 210.0;
    panned.pixels_per_tick = 0.25;
    panned.tick_origin = 777;
    b.uniforms_content(&panned);
    let base_hash = a.finish();
    assert_eq!(base_hash, b.finish(), "纯视口平移/缩放不改变内容指纹");

    let mut c = ContentSignature::new();
    let mut changed = base;
    changed.note_outline = 1 - base.note_outline;
    c.uniforms_content(&changed);
    let mut d = ContentSignature::new();
    d.uniforms_content(&base);
    assert_ne!(d.finish(), c.finish());
}

#[test]
fn signature_accumulates_extra_content_fields() {
    let mut a = ContentSignature::new();
    a.u64(7);
    a.f32_slice(&[1.0, 2.0, 3.0]);
    let mut b = ContentSignature::new();
    b.u64(7);
    b.f32_slice(&[1.0, 2.0, 4.0]);
    assert_ne!(a.finish(), b.finish());
}

#[test]
fn view_compatibility_ignores_window_size_but_keeps_layout_identity() {
    let old = uniforms(0, 0.1, 0.0, 0.0, 12.0, 0);
    let mut resized = old;
    resized.width = 1024.0;
    resized.height = 700.0;
    assert!(view_transform_compatible(&old, &resized));
    let mut swapped = old;
    swapped.orientation = 1;
    assert!(!view_transform_compatible(&old, &swapped));
}

fn headless_render_state() -> Option<std::sync::Arc<eframe::egui_wgpu::RenderState>> {
    use eframe::egui_wgpu::{RenderState, Renderer, RendererOptions};
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.flags = wgpu::InstanceFlags::from_build_config()
        .difference(wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL);
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    let mut required = adapter.features() & wgpu::Features::INDIRECT_FIRST_INSTANCE;
    if adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
        required |= wgpu::Features::TIMESTAMP_QUERY;
        if adapter
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS)
        {
            required |= wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
        }
    }
    let device_desc = wgpu::DeviceDescriptor {
        required_features: required,
        required_limits: wgpu::Limits {
            max_texture_dimension_2d: 8192,
            max_storage_buffers_per_shader_stage: 16,
            ..wgpu::Limits::default()
        },
        ..Default::default()
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&device_desc)).ok()?;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let renderer = Renderer::new(&device, format, RendererOptions::default());
    Some(std::sync::Arc::new(RenderState {
        adapter,
        available_adapters: Vec::new(),
        instance,
        device,
        queue,
        target_format: format,
        renderer: std::sync::Arc::new(eframe::egui::epaint::mutex::RwLock::new(renderer)),
    }))
}

struct SingleTextureFixture {
    wgpu_state: std::sync::Arc<eframe::egui_wgpu::RenderState>,
    renderer: yinhe_wgpu::InstanceRenderer,
    render_ctx: crate::render_context::RenderContext,
    base: Uniforms,
}

fn single_texture_fixture(viewport: (u32, u32)) -> Option<SingleTextureFixture> {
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
    let notes: Vec<NoteInstance> = (0..700u32)
        .map(|i| NoteInstance {
            start_tick: i,
            end_tick: i + 1,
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
    let base = uniforms(0, 0.1, 0.0, 620.0, 10.0, 0);
    Some(SingleTextureFixture {
        wgpu_state,
        renderer,
        render_ctx,
        base,
    })
}

fn run_progressive_frame(
    state: &mut ProgressiveState,
    renderer: &mut yinhe_wgpu::InstanceRenderer,
    render_ctx: &mut crate::render_context::RenderContext,
    budget: &mut crate::paint_budget::SharedFrameBudget,
    uniforms: &Uniforms,
    viewport: (u32, u32),
) -> FrameOutput {
    budget.begin_frame();
    renderer.upload_uniforms(*uniforms);
    state.frame(FrameRequest {
        render_ctx,
        renderer,
        uniforms,
        content_sig: 1,
        data_sig: 1,
        requested_physical: viewport,
        lod_enabled: false,
        selected_has_notes: false,
        paint_budget: budget,
    })
}

/// 单纹理原地渐进期间视口移动时，批处理仍必须按任务锚定视口绘制，
/// 否则会把锚定坐标的批次画成当前视口，重投影后错位。
#[test]
fn detail_batches_keep_anchor_uniforms_when_view_moves() {
    use crate::paint_budget::{CanvasKind, SharedFrameBudget};

    let viewport = (320u32, 200u32);
    let Some(fx) = single_texture_fixture(viewport) else {
        return;
    };
    let SingleTextureFixture {
        wgpu_state,
        mut renderer,
        mut render_ctx,
        base,
        ..
    } = fx;
    let device = wgpu_state.device.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    // 把 chunk 预算压到 1，并强制整帧预测超预算，确保 3 个可见 chunk 分多帧补全。
    state.budget.on_gpu_batch_time(100, 100_000.0);
    state.force_full_gpu_estimate_over_budget();

    let mut panned = base;
    let _ = run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
    );
    assert!(state.detail.is_some(), "超预算应进入原地渐进分批");
    assert_eq!(
        state.front.expect("front").quality,
        RenderedQuality::Partial
    );

    let anchor_scene = SceneKey::new(&base);
    let mut finished = false;
    for step in 1..=12 {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        panned.scroll_x = step as f32 * 3.0;
        let was_detailing = state.detail.is_some();
        let _ = run_progressive_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &panned,
            viewport,
        );
        if was_detailing {
            assert!(
                renderer.current_uniforms() == Some(base),
                "渐进批次必须使用锚定视口 uniforms，而不是当前移动后的视口"
            );
            if let yinhe_wgpu::GpuTimingPoll::Ready(t) = renderer.poll_gpu_timing() {
                budget.record_gpu(CanvasKind::Pr, t.total_ms);
            }
        }
        if state.detail.is_none() {
            finished = true;
            break;
        }
    }
    assert!(finished, "预算 1 下有限批次应最终补完");
    let front = state.front.expect("front");
    assert_eq!(front.quality, RenderedQuality::Raw);
    assert!(
        front.scene.eq_bits(&anchor_scene),
        "补完画面仍锚定首个视口，由重投影贴合当前视口"
    );
}

fn read_rgba(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<[u8; 4]> {
    let bytes_per_row = width * 4;
    let aligned_row = bytes_per_row.div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("single_texture_readback"),
        size: u64::from(aligned_row) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(aligned_row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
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
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(done.load(std::sync::atomic::Ordering::SeqCst));
    let mapped = buffer.slice(..).get_mapped_range().expect("readback map");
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

/// 单纹理在移动 + 大幅缩放过程中始终原子地原地补全；最终停稳画面必须与
/// 同视口一次完整 GPU 绘制逐像素一致，且不会长期停留在错误/残留画面。
#[test]
fn single_texture_progressive_matches_full_draw_after_pan_and_zoom() {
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
        ..
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();

    // 初始进入原地渐进。
    state.budget.on_gpu_batch_time(100, 100_000.0);
    state.force_full_gpu_estimate_over_budget();
    let _ = run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
    );
    assert!(state.detail.is_some());

    // 连续平移 + 大幅缩放，模拟真实交互。
    for step in 1..=20u32 {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let mut moved = base;
        moved.pixels_per_tick = 0.1 + (step % 5) as f32 * 0.02;
        moved.scroll_x = step as f32 * 17.0;
        moved.scroll_y = 620.0 + (step % 3) as f32 * 5.0;
        state.budget.on_gpu_batch_time(100, 100_000.0);
        let _ = run_progressive_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &moved,
            viewport,
        );
    }

    let mut final_u = base;
    final_u.pixels_per_tick = 0.07;
    final_u.scroll_x = 5.0;
    final_u.scroll_y = 620.0;
    // 让共享时间片被其他画布占满，迫使最终视口走原地渐进而非快速整帧。
    budget.record_gpu(crate::paint_budget::CanvasKind::Ar, 12.66);
    let final_scene = SceneKey::new(&final_u);
    let mut saw_final_detail = false;
    let mut settled = false;
    for _ in 0..80 {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        state.budget.on_gpu_batch_time(100, 100_000.0);
        let out = run_progressive_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &final_u,
            viewport,
        );
        if state.detail.is_some() {
            saw_final_detail = true;
        }
        if state.detail.is_none()
            && state
                .front
                .is_some_and(|f| f.quality == RenderedQuality::Raw && f.scene.eq_bits(&final_scene))
            && !out.repaint
        {
            settled = true;
            break;
        }
    }
    assert!(saw_final_detail, "最终视口应走原地渐进分批");
    assert!(settled, "移动 + 缩放后必须停稳在精确当前视口");
    let _ = device.poll(wgpu::PollType::wait_indefinitely());

    let got = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );

    let reference = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("single_texture_reference"),
        size: wgpu::Extent3d {
            width: viewport.0,
            height: viewport.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu_state.target_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let ref_view = reference.create_view(&Default::default());
    renderer.upload_uniforms(final_u);
    let mut enc = device.create_command_encoder(&Default::default());
    renderer.draw(&mut enc, &ref_view, viewport.0, viewport.1);
    queue.submit([enc.finish()]);
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let want = read_rgba(&device, &queue, &reference, viewport.0, viewport.1);
    assert_eq!(got.len(), want.len());
    let diff = got.iter().zip(want.iter()).filter(|(a, b)| a != b).count();
    assert_eq!(diff, 0, "单纹理渐进最终画面必须与完整绘制逐像素一致");
}

/// 超预算启动渐进时，清空必须在同一提交中绘制首批音符，不能出现纯空白帧。
#[test]
fn incremental_start_draws_first_batch_without_blank_frame() {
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
        ..
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    state.budget.on_gpu_batch_time(100, 100_000.0);
    state.force_full_gpu_estimate_over_budget();

    let _ = run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
    );
    assert!(state.detail.is_some(), "预算 1 应停在中途渐进状态");
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let pixels = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let bright = pixels
        .iter()
        .filter(|px| px[0] > 8 || px[1] > 8 || px[2] > 8)
        .count();
    assert!(
        bright > 0,
        "启动渐进的当帧必须已绘制首批音符，而不是只清空纹理留下空白帧"
    );
}

#[test]
fn full_render_fits_uses_measured_gpu_time_and_shared_headroom() {
    use crate::paint_budget::{CanvasKind, SharedFrameBudget};
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    budget.begin_frame();
    // 无 GPU 样本时回退 chunk 预算（默认 256）。
    assert!(state.full_render_fits(256, &budget));
    assert!(!state.full_render_fits(257, &budget));
    // 无样本但设备支持时间戳：允许直画学习真实完整帧耗时。
    state.gpu_timing_supported = true;
    assert!(state.full_render_fits(2700, &budget));
    // 首次冷启动样本可能很慢，但样本不足 3 个仍继续学习而非永久复用旧画面。
    state.record_full_gpu_ms(36.0, 1000);
    assert!(state.full_render_fits(2700, &budget));
    state.record_full_gpu_ms(5.0, 1000);
    assert!(state.full_render_fits(2700, &budget));
    // 3 个样本取中位数（冷启动 36ms 被中位 5ms 排除）：每 chunk 0.005ms；
    // 2700 chunks 预测 13.5ms，超过 12.67ms 时间片。批次样本不参与整帧预测。
    state.record_full_gpu_ms(5.0, 1000);
    assert!(!state.full_render_fits(2700, &budget));
    // 其他画布占 4ms 后余量 8.67ms：1700 chunks=8.5ms 可整帧，1800=9ms 不可。
    budget.record_gpu(CanvasKind::Ar, 4.0);
    assert!(state.full_render_fits(1700, &budget));
    assert!(!state.full_render_fits(1800, &budget));
}

/// 连续移动中间帧像素回归 + 超预算移动时保留完整旧画面、停稳后立即渐进。
#[test]
fn moving_reuses_complete_texture_until_stop_then_starts_detail() {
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
        ..
    } = fx;
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let mut state = ProgressiveState::default();
    let mut budget = SharedFrameBudget::default();
    // 先让整帧预测在预算内：连续移动的每个中间帧都应立即更新。
    state.gpu_ms_per_chunk = 0.001;
    let _ = run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &base,
        viewport,
    );
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let mut prev_pixels = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    let mut last_scene = base;
    for step in 1..=4u32 {
        last_scene.scroll_x = step as f32 * 3.0;
        let _ = run_progressive_frame(
            &mut state,
            &mut renderer,
            &mut render_ctx,
            &mut budget,
            &last_scene,
            viewport,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        assert!(state.detail.is_none(), "预算内连续移动应直接整帧更新");
        let front = state.front.expect("front");
        assert_eq!(front.quality, RenderedQuality::Raw);
        assert!(front.scene.eq_bits(&SceneKey::new(&last_scene)));
        let pixels = read_rgba(
            &device,
            &queue,
            render_ctx.front_texture(),
            viewport.0,
            viewport.1,
        );
        assert_ne!(
            pixels, prev_pixels,
            "连续移动的中间帧必须实际更新像素，而不是停留在旧帧"
        );
        prev_pixels = pixels;
    }

    // 清空上一笔 GPU 时间戳，手动把估算推到超预算。
    for _ in 0..16 {
        if matches!(
            renderer.poll_gpu_timing(),
            yinhe_wgpu::GpuTimingPoll::Pending
        ) {
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        } else {
            break;
        }
    }
    state.force_full_gpu_estimate_over_budget();
    let mut moving_view = last_scene;
    moving_view.scroll_x += 3.0;
    let out = run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &moving_view,
        viewport,
    );
    assert!(matches!(out.paint, PaintPlan::Preview(_)));
    assert!(out.repaint);
    assert!(
        state.detail.is_none(),
        "超预算移动期间应优先保留完整旧画面，而不是立刻清屏扫描"
    );
    let deferred = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    assert_eq!(
        deferred, prev_pixels,
        "复用旧画面期间纹理必须保持完整旧内容，不能被清空"
    );

    // 同一视口下一帧表示移动停止：立即开始原地渐进，不能长期停在旧画面。
    let _ = run_progressive_frame(
        &mut state,
        &mut renderer,
        &mut render_ctx,
        &mut budget,
        &moving_view,
        viewport,
    );
    let moving_scene = SceneKey::new(&moving_view);
    let updated_current = state
        .front
        .is_some_and(|f| f.scene.eq_bits(&moving_scene) && f.quality == RenderedQuality::Raw);
    assert!(
        state.detail.is_some() || updated_current,
        "停稳后必须立即启动补全并推进当前视口（预算足够时也应在首帧完成）"
    );
    if state.detail.is_some() {
        assert_eq!(
            state.front.expect("front").quality,
            RenderedQuality::Partial
        );
    }
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let first_batch = read_rgba(
        &device,
        &queue,
        render_ctx.front_texture(),
        viewport.0,
        viewport.1,
    );
    assert!(
        first_batch
            .iter()
            .any(|px| px[0] > 8 || px[1] > 8 || px[2] > 8),
        "停稳后的补全首帧必须立即绘制可见内容，不能留下纯空白帧"
    );
}

#[test]
fn gpu_per_chunk_estimate_is_smoothed_against_single_outlier() {
    let mut state = ProgressiveState::default();
    state.record_gpu_ms_per_chunk(10.0, 1000);
    assert!((state.gpu_ms_per_chunk - 0.01).abs() < 1e-9);
    // 单个慢样本只按 0.3 权重注入，不能把整帧预测直接翻倍卡死。
    state.record_gpu_ms_per_chunk(30.0, 1000);
    assert!((state.gpu_ms_per_chunk - 0.016).abs() < 1e-9);
    // 后续恢复正常样本后预测继续下降。
    state.record_gpu_ms_per_chunk(10.0, 1000);
    assert!((state.gpu_ms_per_chunk - 0.0142).abs() < 1e-9);
}
