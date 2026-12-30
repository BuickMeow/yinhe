//! PR Ghost 连续拖动 / Undo 后立即拖动端到端基准子模块。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use yinhe_core::YinModel;
use yinhe_types::HiddenNotes;
use yinhe_wgpu::{InstanceRenderer, Uniforms};

use super::{
    bench_undo, commit_bench_edit, env_usize, log_memory, max_of, memory_fields, percentile_of,
    select_range_notes,
};
use crate::broken_world_bench::{
    KEY_HEIGHT, PR_KW, gpu_device, load_scene, track_colors, wait_gpu,
};
use crate::piano_view::gpu_upload::UploadSyncState;
use crate::piano_view::progressive::{ContentVersion, ProgressiveState};
use crate::render_context::RenderContext;

/// Ghost 连续拖动端到端基准（ignored，release，需 44M 本地工程与真实 GPU）。
///
/// 生产 `gpu::upload_and_prepare` 驱动：底图保持精确后连续移动单音符或群组
/// Ghost，逐帧测量输入预览构建 → 准备/上传 → 提交 → GPU 完成；验证底图零
/// 重绘/零取消与真实像素输出。滚动缩放、LOD、群组与 Undo 后立即拖动均有独立
/// 场景。真实桌面前台呈现时延仍需 Tracy GUI 会话复核。
struct GhostBenchDriver {
    renderer: InstanceRenderer,
    ctx: RenderContext,
    progressive: ProgressiveState,
    ghost_handoff: crate::piano_view::ghost_handoff::GhostHandoff,
    note_cache: yinhe_wgpu::NoteLayerCache,
    upload_sync: UploadSyncState,
    doc: yinhe_editor_core::Document,
    view: yinhe_types::PianoRollView,
    track_visible: Vec<bool>,
    track_selected: HashSet<u16>,
    hidden: HiddenNotes,
    track_colors: Vec<[f32; 4]>,
    exclude_table: Vec<[u32; 2]>,
    exclude_mask: u32,
    exclude_hash: u64,
    tv_hash: u64,
    viewport: (u32, u32),
    lod_enabled: bool,
}

impl GhostBenchDriver {
    fn new(
        wgpu_state: &Arc<eframe::egui_wgpu::RenderState>,
        viewport: (u32, u32),
        model: Arc<YinModel>,
        base_scroll: f64,
        ppu: f64,
        lod_enabled: bool,
    ) -> Self {
        let main_w = f64::from(viewport.0 as f32 - PR_KW);
        let scroll_y = (128.0 * KEY_HEIGHT - 61.0 * KEY_HEIGHT - viewport.1 as f32 * 0.5).max(0.0);
        let view = yinhe_types::PianoRollView {
            key_height: KEY_HEIGHT,
            viewport_h: viewport.1 as f32,
            main_size: main_w as f32,
            base: yinhe_types::TimelineViewBase {
                pixels_per_tick: ppu,
                scroll_x: base_scroll,
                scroll_y: f64::from(scroll_y),
                left_panel_width: PR_KW,
                dirty: true,
                track_panel_row_height: 40.0,
                track_panel_scroll_y: 0.0,
                follow_target: None,
                follow_anim_start: 0.0,
                follow_anim_elapsed: 0.0,
            },
            ..Default::default()
        };
        let mut doc = yinhe_editor_core::Document::empty();
        doc.data.model = model;
        let track_colors = track_colors(&doc.data.model);
        let track_visible = vec![true; doc.data.model.tracks.len()];
        let tv_hash = yinhe_wgpu::hash_bools(&track_visible);
        let mut renderer = InstanceRenderer::new(
            wgpu_state.device.clone(),
            wgpu_state.queue.clone(),
            wgpu_state.target_format,
        );
        renderer.set_lod_enabled(lod_enabled);
        let ctx = RenderContext::from_render_state(Arc::clone(wgpu_state), viewport.0, viewport.1);
        Self {
            renderer,
            ctx,
            progressive: ProgressiveState::default(),
            ghost_handoff: Default::default(),
            note_cache: yinhe_wgpu::NoteLayerCache::new(2),
            upload_sync: UploadSyncState::default(),
            doc,
            view,
            track_visible,
            track_selected: HashSet::new(),
            hidden: HiddenNotes::default(),
            track_colors,
            exclude_table: Vec::new(),
            exclude_mask: 0,
            exclude_hash: 0,
            tv_hash,
            viewport,
            lod_enabled,
        }
    }

    fn prepare(
        &mut self,
        ghost: &[(u32, u32, u8, u16, u8)],
        ghost_selected: bool,
        erase: &[(u32, u32, u8, u16)],
        hover: Option<crate::piano_view::automation_panel::VelocityHoverNote>,
    ) -> crate::piano_view::gpu::GpuPrepared {
        let mut t_prepare_end = None;
        let viewport = self.viewport;
        let model = Arc::clone(&self.doc.data.model);
        let note_sig = yinhe_core::note_geometry_signature(
            &model.note_revisions,
            Some(&model.region_revisions),
        );
        crate::piano_view::gpu::upload_and_prepare(
            &mut self.renderer,
            &mut self.note_cache,
            &mut self.ctx,
            &mut self.progressive,
            &mut self.ghost_handoff,
            None,
            &self.view,
            Some(model.as_ref()),
            Some(&model),
            &self.doc.edit.selected,
            &self.track_visible,
            &self.track_selected,
            None,
            &self.hidden,
            &self.track_colors,
            self.doc.data.revision,
            1,
            note_sig,
            self.tv_hash,
            0,
            &model.note_revisions,
            &mut self.doc.data.pending_gpu_note_deltas,
            &mut self.upload_sync,
            ghost.to_vec(),
            ghost_selected,
            erase,
            hover,
            &self.exclude_table,
            self.exclude_mask,
            self.exclude_hash,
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
            self.lod_enabled,
            false,
            None,
            false,
            &crate::render_context::UiWake::default(),
            &mut t_prepare_end,
        )
    }

    fn uniforms(&self) -> Uniforms {
        let viewport = self.viewport;
        let job = yinhe_wgpu::build_render_job(
            viewport.0,
            viewport.1,
            &self.view,
            &self.doc.edit.selected,
            &self.track_colors,
            0.0,
            false,
            0,
        );
        Uniforms {
            unfilled_factor: 0.75,
            exclude_mask: self.exclude_mask,
            ..job.uniforms
        }
    }

    fn settle_base(&mut self, device: &wgpu::Device) -> Option<ContentVersion> {
        let uniforms = self.uniforms();
        if self.lod_enabled {
            // LOD 摘要层不是 Raw 精确质量，无法用 current_display_exact 判定；
            // 以连续稳定帧（无新纹理更新/整帧/渐进启动）确认底图已停稳。
            let mut prev = self.progressive.perf_snapshot();
            let mut stable = 0usize;
            let mut last_version = None;
            for _ in 0..800 {
                let prepared = self.prepare(&[], false, &[], None);
                wait_gpu(device);
                last_version = prepared.version;
                let now = self.progressive.perf_snapshot();
                let unchanged = now.texture_updates == prev.texture_updates
                    && now.full_redraws == prev.full_redraws
                    && now.progressive_starts == prev.progressive_starts;
                stable = if prepared.version.is_some() && unchanged {
                    stable + 1
                } else {
                    0
                };
                if stable >= 3 {
                    return prepared.version;
                }
                prev = now;
            }
            return last_version;
        }
        for _ in 0..800 {
            let prepared = self.prepare(&[], false, &[], None);
            wait_gpu(device);
            if let Some(version) = prepared.version
                && self
                    .progressive
                    .current_display_exact(version, &uniforms, self.viewport)
            {
                return Some(version);
            }
        }
        None
    }
}
fn read_texture_pixel(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    x: u32,
    y: u32,
) -> [u8; 4] {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("ghost_bench_pixel"),
        size: 256,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d { x, y, z: 0 },
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(1),
            },
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([enc.finish()]);
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done2 = Arc::clone(&done);
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| {
        done2.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    assert!(done.load(std::sync::atomic::Ordering::SeqCst));
    let mapped = buffer
        .slice(..)
        .get_mapped_range()
        .expect("ghost pixel readback map");
    let px = [mapped[0], mapped[1], mapped[2], mapped[3]];
    drop(mapped);
    buffer.unmap();
    px
}

fn ghost_screen_bounds(uniforms: &Uniforms, ghost: (u32, u32, u8, u16, u8)) -> (f32, f32, f32) {
    let (start, end, key, _, _) = ghost;
    let ppu = uniforms.pixels_per_tick;
    let left = uniforms.keyboard_width + (start as f32 - uniforms.tick_origin as f32) * ppu
        - uniforms.scroll_x;
    let width = ((end.saturating_sub(start)) as f32 * ppu).max(2.0);
    let row = uniforms.key_row(key) as f32;
    let y = (uniforms.row_count.max(1) as f32 - 1.0 - row) * uniforms.key_height
        - uniforms.scroll_y
        + uniforms.key_height * 0.5;
    (left, left + width, y)
}

/// 选择在视口中央安全区内的候选，保证 Ghost 拖动偏移与滚动/缩放后仍不会被
/// 键盘/视口边缘裁剪，从而能验证真实绘制像素。
fn ghost_in_central_view(
    uniforms: &Uniforms,
    ghost: (u32, u32, u8, u16, u8),
    margin_x: f32,
) -> bool {
    let (left, right, y) = ghost_screen_bounds(uniforms, ghost);
    left >= uniforms.keyboard_width + margin_x
        && right <= uniforms.width - margin_x
        && y >= 8.0
        && y <= uniforms.height - 8.0
}

fn central_tick_range(uniforms: &Uniforms, margin: f32) -> (u32, u32) {
    let ppu = f64::from(uniforms.pixels_per_tick.max(1e-9));
    let origin = f64::from(uniforms.tick_origin);
    let kb = f64::from(uniforms.keyboard_width);
    let scroll = f64::from(uniforms.scroll_x);
    let tick_at = |px: f64| origin + (px - kb + scroll) / ppu;
    let lo = tick_at(kb + f64::from(margin)).floor().max(0.0);
    let hi = tick_at(f64::from(uniforms.width) - f64::from(margin))
        .ceil()
        .max(lo + 1.0);
    (
        lo.min(f64::from(u32::MAX)) as u32,
        hi.min(f64::from(u32::MAX)) as u32,
    )
}

fn ghost_note_center_pixel(
    uniforms: &Uniforms,
    ghost: (u32, u32, u8, u16, u8),
) -> Option<(u32, u32)> {
    let (start, end, key, _, _) = ghost;
    let ppu = uniforms.pixels_per_tick;
    let left = uniforms.keyboard_width + (start as f32 - uniforms.tick_origin as f32) * ppu
        - uniforms.scroll_x;
    let width = ((end.saturating_sub(start)) as f32 * ppu).max(2.0);
    let row = uniforms.key_row(key) as f32;
    let y = (uniforms.row_count.max(1) as f32 - 1.0 - row) * uniforms.key_height
        - uniforms.scroll_y
        + uniforms.key_height * 0.5;
    let x = left + (width * 0.5).min(4.0);
    let w = uniforms.width.max(1.0);
    let h = uniforms.height.max(1.0);
    if x >= 0.0 && x < w && y >= 0.0 && y < h {
        Some((x as u32, y as u32))
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug)]
enum GhostScenario {
    RawSingle,
    RawGroup,
    LodSingle,
    ScrollZoom,
}

impl GhostScenario {
    fn name(self) -> &'static str {
        match self {
            Self::RawSingle => "raw_single",
            Self::RawGroup => "raw_group",
            Self::LodSingle => "lod_single",
            Self::ScrollZoom => "scroll_zoom",
        }
    }
    fn notes(self) -> usize {
        match self {
            Self::RawSingle | Self::LodSingle | Self::ScrollZoom => 1,
            Self::RawGroup => env_usize("YIN_GHOST_GROUP_NOTES", 3000),
        }
    }
    fn lod(self) -> bool {
        matches!(self, Self::LodSingle)
    }
    fn dynamic_view(self) -> bool {
        matches!(self, Self::ScrollZoom)
    }
    fn parse(name: &str) -> Option<Self> {
        match name.trim() {
            "raw_single" => Some(Self::RawSingle),
            "raw_group" => Some(Self::RawGroup),
            "lod_single" => Some(Self::LodSingle),
            "scroll_zoom" => Some(Self::ScrollZoom),
            _ => None,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_ghost_scenario(
    wgpu_state: &Arc<eframe::egui_wgpu::RenderState>,
    scene: &crate::broken_world_bench::Scene,
    scenario: GhostScenario,
    base_scroll: f64,
    ppu: f64,
    vp: (u32, u32),
    frames: usize,
) {
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let main_w = f64::from(vp.0 as f32) - f64::from(PR_KW);
    let center_tick = (base_scroll + main_w * 0.5) / ppu;
    let mut driver = GhostBenchDriver::new(
        wgpu_state,
        vp,
        Arc::clone(&scene.model),
        base_scroll,
        ppu,
        scenario.lod(),
    );
    let Some(baseline_version) = driver.settle_base(&device) else {
        panic!("Ghost 场景 {} 底图未在有限帧内精确收敛", scenario.name());
    };
    let base_uniforms = driver.uniforms();
    // 固定选择中央音高区与安全横向区，避免拖动偏移/滚动缩放后落出视口。
    let (tick_lo, tick_hi) = central_tick_range(&base_uniforms, 180.0);
    let pool = select_range_notes(
        &scene.model,
        50..=70,
        tick_lo,
        tick_hi,
        scenario.notes().saturating_mul(8).max(8),
    );
    let visible: Vec<(u8, yinhe_types::Note)> = pool
        .into_iter()
        .filter(|&(key, n)| {
            ghost_in_central_view(
                &base_uniforms,
                (n.start_tick, n.end_tick, key, n.track, n.velocity),
                180.0,
            )
        })
        .collect();
    assert!(
        visible.len() >= scenario.notes(),
        "Ghost 场景 {:?} 需要 {} 个中央可见音符候选，实际 {}",
        scenario.name(),
        scenario.notes(),
        visible.len()
    );
    let ghost_base: Vec<(u32, u32, u8, u16, u8)> = visible
        .iter()
        .take(scenario.notes())
        .map(|&(key, n)| (n.start_tick, n.end_tick, key, n.track, n.velocity))
        .collect();
    let baseline_img = driver.renderer.gpu_upload_stats();
    let baseline_perf = driver.progressive.perf_snapshot();
    let baseline_partial = driver.progressive.partial_refresh_stats();
    log_memory(&format!("ghost_{}_baseline", scenario.name()));
    let overlay_target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ghost_bench_target"),
        size: wgpu::Extent3d {
            width: vp.0,
            height: vp.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu_state.target_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let overlay_view = overlay_target.create_view(&Default::default());
    let mut input_build_ms = Vec::with_capacity(frames);
    let mut prepare_ms = Vec::with_capacity(frames);
    let mut submit_ms = Vec::with_capacity(frames);
    let mut present_ms = Vec::with_capacity(frames);
    let mut total_ms = Vec::with_capacity(frames);
    let mut overlay_write_bytes = 0u64;
    let mut overlay_instances = 0usize;
    let mut last_ghost: Vec<(u32, u32, u8, u16, u8)> = Vec::new();
    let mut last_version: Option<ContentVersion> = None;
    for step in 0..frames {
        if scenario.dynamic_view() {
            let phase = step as f64 * 0.55;
            let zoomed_ppu = ppu * (1.0 + 0.03 * (phase * 0.7).sin());
            // 围绕中心 tick 缩放并叠加横向平移，避免大 tick 工程因只改 ppu 跳到别的区段。
            let scroll_x = (center_tick * zoomed_ppu - main_w * 0.5 + phase.sin() * 90.0).max(0.0);
            driver.view.base.scroll_x = scroll_x;
            driver.view.base.pixels_per_tick = zoomed_ppu;
        }
        let input_at = Instant::now();
        #[cfg(feature = "tracy")]
        let input_span = tracy_client::span!("GhostBench::InputBuild");
        let offset_px = ((step % 8) as i64 - 4) * 6;
        let current_ppu = driver.view.base.pixels_per_tick;
        let offset_ticks = (offset_px as f64 / current_ppu).round() as i64;
        let ghost: Vec<(u32, u32, u8, u16, u8)> = ghost_base
            .iter()
            .map(|&(s, e, k, t, v)| {
                let s = (i64::from(s) + offset_ticks).max(0) as u32;
                let e = (i64::from(e) + offset_ticks).max(i64::from(s) + 1) as u32;
                (s, e, k, t, v)
            })
            .collect();
        let built_at = Instant::now();
        #[cfg(feature = "tracy")]
        drop(input_span);
        #[cfg(feature = "tracy")]
        let prepare_span = tracy_client::span!("GhostBench::Prepare");
        let prepared = driver.prepare(&ghost, true, &[], None);
        #[cfg(feature = "tracy")]
        drop(prepare_span);
        let prepared_at = Instant::now();
        if !scenario.dynamic_view() {
            assert_eq!(
                prepared.version,
                Some(baseline_version),
                "{}: Ghost 不得改变底图内容版本",
                scenario.name()
            );
        }
        last_version = prepared.version;
        let overlay = prepared
            .ghost_overlay
            .unwrap_or_else(|| panic!("{}: Ghost 应生成即时叠加层", scenario.name()));
        let stats = driver
            .renderer
            .immediate_overlay_upload_stats()
            .expect("即时叠加上传统计");
        overlay_write_bytes += stats.write_bytes;
        overlay_instances = stats.instances;
        assert_eq!(
            stats.instances,
            ghost_base.len(),
            "{}: 叠加层实例数应与 Ghost 数一致",
            scenario.name()
        );
        #[cfg(feature = "tracy")]
        let submit_span = tracy_client::span!("GhostBench::Submit");
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ghost_bench_overlay_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &overlay_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_viewport(0.0, 0.0, vp.0 as f32, vp.1 as f32, 0.0, 1.0);
            pass.set_scissor_rect(0, 0, vp.0, vp.1);
            overlay.paint(&mut pass);
        }
        queue.submit([enc.finish()]);
        #[cfg(feature = "tracy")]
        drop(submit_span);
        let submitted_at = Instant::now();
        #[cfg(feature = "tracy")]
        let wait_span = tracy_client::span!("GhostBench::WaitGPU");
        wait_gpu(&device);
        #[cfg(feature = "tracy")]
        drop(wait_span);
        let presented_at = Instant::now();
        input_build_ms.push((built_at - input_at).as_secs_f64() * 1000.0);
        prepare_ms.push((prepared_at - built_at).as_secs_f64() * 1000.0);
        submit_ms.push((submitted_at - prepared_at).as_secs_f64() * 1000.0);
        present_ms.push((presented_at - submitted_at).as_secs_f64() * 1000.0);
        total_ms.push((presented_at - input_at).as_secs_f64() * 1000.0);
        last_ghost = ghost;
    }

    let final_uniforms = driver.uniforms();
    let pixel = last_ghost
        .iter()
        .find_map(|&g| ghost_note_center_pixel(&final_uniforms, g).map(|(x, y)| (g, x, y)))
        .expect("至少一个 Ghost 应位于当前视口内以验证像素");
    let pixel_rgba = read_texture_pixel(&device, &queue, &overlay_target, pixel.1, pixel.2);
    assert!(
        pixel_rgba[3] > 0 && (pixel_rgba[0] > 0 || pixel_rgba[1] > 0 || pixel_rgba[2] > 0),
        "{}: Ghost 应实际绘制到目标像素，实际 {pixel_rgba:?}",
        scenario.name()
    );
    let after_img = driver.renderer.gpu_upload_stats();
    let perf_after = driver.progressive.perf_snapshot();
    let partial_after = driver.progressive.partial_refresh_stats();
    let base_full_redraws = perf_after
        .full_redraws
        .saturating_sub(baseline_perf.full_redraws);
    let base_tex_updates = perf_after
        .texture_updates
        .saturating_sub(baseline_perf.texture_updates);
    let base_cancellations = perf_after
        .task_cancellations
        .saturating_sub(baseline_perf.task_cancellations);
    let base_progressive_starts = perf_after
        .progressive_starts
        .saturating_sub(baseline_perf.progressive_starts);
    let base_partial_refreshes = partial_after.0.saturating_sub(baseline_partial.0);
    let base_note_bytes = after_img.note_bytes.saturating_sub(baseline_img.note_bytes);
    let base_copy_bytes = after_img.copy_bytes.saturating_sub(baseline_img.copy_bytes);
    let base_args_calls = after_img.args_calls.saturating_sub(baseline_img.args_calls);
    eprintln!(
        "[ghost][drag] scenario={} notes={} frames={} lod={} dynamic_view={} latency_frames=0 input_p95={:.3} input_max={:.3} prepare_p50={:.2} prepare_p95={:.2} prepare_p99={:.2} prepare_max={:.2} submit_p50={:.2} submit_p95={:.2} submit_max={:.2} present_p50={:.2} present_p95={:.2} present_p99={:.2} present_max={:.2} total_p50={:.2} total_p95={:.2} total_p99={:.2} total_max={:.2} overlay_instances={} overlay_write_bytes={} base_full_redraws={} base_tex_updates={} base_cancellations={} base_progressive_starts={} base_partial_refreshes={} base_note_bytes={} base_copy_bytes={} base_args_calls={} pixel=({}, {}, {:?}) last_version={:?} cull_ws={:?} {}",
        scenario.name(),
        ghost_base.len(),
        frames,
        scenario.lod(),
        scenario.dynamic_view(),
        percentile_of(&input_build_ms, 0.95),
        max_of(&input_build_ms),
        percentile_of(&prepare_ms, 0.5),
        percentile_of(&prepare_ms, 0.95),
        percentile_of(&prepare_ms, 0.99),
        max_of(&prepare_ms),
        percentile_of(&submit_ms, 0.5),
        percentile_of(&submit_ms, 0.95),
        max_of(&submit_ms),
        percentile_of(&present_ms, 0.5),
        percentile_of(&present_ms, 0.95),
        percentile_of(&present_ms, 0.99),
        max_of(&present_ms),
        percentile_of(&total_ms, 0.5),
        percentile_of(&total_ms, 0.95),
        percentile_of(&total_ms, 0.99),
        max_of(&total_ms),
        overlay_instances,
        overlay_write_bytes,
        base_full_redraws,
        base_tex_updates,
        base_cancellations,
        base_progressive_starts,
        base_partial_refreshes,
        base_note_bytes,
        base_copy_bytes,
        base_args_calls,
        pixel.1,
        pixel.2,
        pixel_rgba,
        last_version,
        driver.renderer.cull_workspace_stats(),
        memory_fields(),
    );
    if !scenario.dynamic_view() {
        assert_eq!(
            base_full_redraws,
            0,
            "{}: Ghost 拖动不得触发底图整帧重建",
            scenario.name()
        );
        assert_eq!(
            base_tex_updates,
            0,
            "{}: Ghost 拖动不得更新底图纹理",
            scenario.name()
        );
        assert_eq!(
            base_cancellations,
            0,
            "{}: Ghost 拖动不得取消底图渐进任务",
            scenario.name()
        );
        assert_eq!(
            base_progressive_starts,
            0,
            "{}: Ghost 拖动不得启动底图渐进任务",
            scenario.name()
        );
        assert_eq!(
            base_partial_refreshes,
            0,
            "{}: Ghost 拖动不得触发底图局部刷新",
            scenario.name()
        );
        assert_eq!(
            base_note_bytes,
            0,
            "{}: Ghost 拖动不得上传底图音符",
            scenario.name()
        );
        assert_eq!(
            base_copy_bytes,
            0,
            "{}: Ghost 拖动不得搬运底图 GPU 实例",
            scenario.name()
        );
        assert_eq!(
            base_args_calls,
            0,
            "{}: Ghost 拖动不得重提底图 cull 参数",
            scenario.name()
        );
    }
    log_memory(&format!("ghost_{}_end", scenario.name()));
}

#[test]
#[ignore = "需要本地 Broken World 44M MIDI 与真实 GPU（release 运行，可能较长）"]
fn ghost_drag_bench() {
    #[cfg(feature = "tracy")]
    let _tracy = tracy_client::Client::start();
    let scene = load_scene();
    let Some(wgpu_state) = gpu_device() else {
        eprintln!("[ghost] no wgpu adapter; skipped");
        return;
    };
    let vp = (scene.pr_w as u32, scene.pr_h as u32);
    let ppu = scene.ppu;
    let main_w = f64::from(scene.pr_w) - f64::from(PR_KW);
    let base_scroll = (scene.center_tick * ppu - main_w * 0.5).max(0.0);
    let frames = env_usize("YIN_GHOST_FRAMES", 16);
    let filter = std::env::var("YIN_GHOST_SCENARIOS")
        .unwrap_or_else(|_| "raw_single,raw_group,lod_single,scroll_zoom".to_string());
    let scenarios: Vec<GhostScenario> =
        filter.split(',').filter_map(GhostScenario::parse).collect();
    assert!(!scenarios.is_empty(), "YIN_GHOST_SCENARIOS 无有效场景");
    for scenario in scenarios {
        run_ghost_scenario(&wgpu_state, &scene, scenario, base_scroll, ppu, vp, frames);
    }
}

#[test]
#[ignore = "需要本地 Broken World 44M MIDI 与真实 GPU（release 运行，可能较长）"]
fn undo_then_drag_bench() {
    #[cfg(feature = "tracy")]
    let _tracy = tracy_client::Client::start();
    let scene = load_scene();
    let Some(wgpu_state) = gpu_device() else {
        eprintln!("[ghost][undo_drag] no wgpu adapter; skipped");
        return;
    };
    let device = wgpu_state.device.clone();
    let queue = wgpu_state.queue.clone();
    let vp = (scene.pr_w as u32, scene.pr_h as u32);
    let ppu = scene.ppu;
    let main_w = f64::from(scene.pr_w) - f64::from(PR_KW);
    let base_scroll = (scene.center_tick * ppu - main_w * 0.5).max(0.0);
    let frames = env_usize("YIN_GHOST_FRAMES", 16);
    let mut driver = GhostBenchDriver::new(
        &wgpu_state,
        vp,
        Arc::clone(&scene.model),
        base_scroll,
        ppu,
        false,
    );
    let Some(_) = driver.settle_base(&device) else {
        panic!("undo_then_drag_bench: 初始底图未精确收敛");
    };
    let base_uniforms = driver.uniforms();
    let (tick_lo, tick_hi) = central_tick_range(&base_uniforms, 80.0);
    let visible: Vec<(u8, yinhe_types::Note)> =
        select_range_notes(&scene.model, 50..=70, tick_lo, tick_hi, 64)
            .into_iter()
            .filter(|&(key, n)| {
                ghost_in_central_view(
                    &base_uniforms,
                    (n.start_tick, n.end_tick, key, n.track, n.velocity),
                    80.0,
                )
            })
            .collect();
    let Some(&(key, note)) = visible.first() else {
        panic!("undo_then_drag_bench: 无中央可见音符");
    };
    let baseline_perf = driver.progressive.perf_snapshot();
    let baseline_img = driver.renderer.gpu_upload_stats();
    let edit_started = Instant::now();
    let before = driver.doc.capture_snapshot();
    let action = driver.doc.set_note_end_tick(
        key,
        note.start_tick,
        note.track,
        note.id,
        note.end_tick.saturating_add(60),
    );
    commit_bench_edit(&mut driver.doc, action, "ghost-undo-drag", before);
    let edit_command_ms = edit_started.elapsed().as_secs_f64() * 1000.0;
    let edit_settle_started = Instant::now();
    let Some(_) = driver.settle_base(&device) else {
        panic!("undo_then_drag_bench: 编辑后底图未收敛");
    };
    let edit_settle_ms = edit_settle_started.elapsed().as_secs_f64() * 1000.0;
    let before_undo_perf = driver.progressive.perf_snapshot();
    let before_undo_img = driver.renderer.gpu_upload_stats();
    let ghost_base: Vec<(u32, u32, u8, u16, u8)> = vec![(
        note.start_tick,
        note.end_tick,
        key,
        note.track,
        note.velocity,
    )];
    let overlay_target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ghost_undo_drag_target"),
        size: wgpu::Extent3d {
            width: vp.0,
            height: vp.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu_state.target_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let overlay_view = overlay_target.create_view(&Default::default());
    let mut input_build_ms = Vec::with_capacity(frames);
    let mut prepare_ms = Vec::with_capacity(frames);
    let mut submit_ms = Vec::with_capacity(frames);
    let mut present_ms = Vec::with_capacity(frames);
    let mut total_ms = Vec::with_capacity(frames);
    let mut overlay_write_bytes = 0u64;
    let mut overlay_instances = 0usize;
    let undo_started = Instant::now();
    bench_undo(&mut driver.doc);
    let undo_command_ms = undo_started.elapsed().as_secs_f64() * 1000.0;
    let mut undo_version = None;
    let mut last_ghost = ghost_base[0];
    for step in 0..frames {
        let input_at = Instant::now();
        let offset_px = ((step % 8) as i64 - 4) * 6;
        let offset_ticks = (offset_px as f64 / ppu).round() as i64;
        let (s, e, k, t, v) = ghost_base[0];
        let s = (i64::from(s) + offset_ticks).max(0) as u32;
        let e = (i64::from(e) + offset_ticks).max(i64::from(s) + 1) as u32;
        let ghost = [(s, e, k, t, v)];
        let built_at = Instant::now();
        let prepared = driver.prepare(&ghost, true, &[], None);
        let prepared_at = Instant::now();
        let version = prepared.version;
        match undo_version {
            None => undo_version = version,
            Some(first) => assert_eq!(version, Some(first), "Undo 后底图版本应稳定"),
        }
        let overlay = prepared
            .ghost_overlay
            .expect("Undo 后立即拖动应生成即时叠加层");
        let stats = driver
            .renderer
            .immediate_overlay_upload_stats()
            .expect("即时叠加上传统计");
        overlay_write_bytes += stats.write_bytes;
        overlay_instances = stats.instances;
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ghost_undo_drag_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &overlay_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_viewport(0.0, 0.0, vp.0 as f32, vp.1 as f32, 0.0, 1.0);
            pass.set_scissor_rect(0, 0, vp.0, vp.1);
            overlay.paint(&mut pass);
        }
        queue.submit([enc.finish()]);
        let submitted_at = Instant::now();
        wait_gpu(&device);
        let presented_at = Instant::now();
        input_build_ms.push((built_at - input_at).as_secs_f64() * 1000.0);
        prepare_ms.push((prepared_at - built_at).as_secs_f64() * 1000.0);
        submit_ms.push((submitted_at - prepared_at).as_secs_f64() * 1000.0);
        present_ms.push((presented_at - submitted_at).as_secs_f64() * 1000.0);
        total_ms.push((presented_at - input_at).as_secs_f64() * 1000.0);
        last_ghost = (s, e, k, t, v);
    }
    let drag_done = Instant::now();
    let final_uniforms = driver.uniforms();
    let (px, py) = ghost_note_center_pixel(&final_uniforms, last_ghost)
        .expect("Undo 后 Ghost 应位于视口内以验证像素");
    let pixel_rgba = read_texture_pixel(&device, &queue, &overlay_target, px, py);
    assert!(
        pixel_rgba[3] > 0 && (pixel_rgba[0] > 0 || pixel_rgba[1] > 0 || pixel_rgba[2] > 0),
        "Undo 后立即拖动应实际绘制 Ghost 像素，实际 {pixel_rgba:?}"
    );
    let Some(_) = driver.settle_base(&device) else {
        panic!("undo_then_drag_bench: Undo 后底图未收敛");
    };
    let base_converge_ms = undo_started.elapsed().as_secs_f64() * 1000.0;
    let after_perf = driver.progressive.perf_snapshot();
    let after_img = driver.renderer.gpu_upload_stats();
    let reverted = driver.doc.data.model.notes[key as usize]
        .iter()
        .find(|n| n.id == note.id)
        .is_some_and(|n| n.end_tick == note.end_tick);
    assert!(reverted, "Undo 应恢复原音符 gate");
    eprintln!(
        "[ghost][undo_drag] frames={} edit_command_ms={:.2} edit_settle_ms={:.2} undo_command_ms={:.2} drag_wall_ms={:.2} input_p95={:.3} input_max={:.3} prepare_p50={:.2} prepare_p95={:.2} prepare_max={:.2} submit_p50={:.2} submit_p95={:.2} submit_max={:.2} present_p50={:.2} present_p95={:.2} present_max={:.2} total_p50={:.2} total_p95={:.2} total_p99={:.2} total_max={:.2} overlay_instances={} overlay_write_bytes={} undo_to_base_converge_ms={:.2} base_full_redraws={} base_tex_updates={} base_cancellations={} base_progressive_starts={} base_partial_refreshes={} base_note_bytes={} base_copy_bytes={} base_args_calls={} pixel=({}, {}, {:?}) {}",
        frames,
        edit_command_ms,
        edit_settle_ms,
        undo_command_ms,
        drag_done.duration_since(undo_started).as_secs_f64() * 1000.0,
        percentile_of(&input_build_ms, 0.95),
        max_of(&input_build_ms),
        percentile_of(&prepare_ms, 0.5),
        percentile_of(&prepare_ms, 0.95),
        max_of(&prepare_ms),
        percentile_of(&submit_ms, 0.5),
        percentile_of(&submit_ms, 0.95),
        max_of(&submit_ms),
        percentile_of(&present_ms, 0.5),
        percentile_of(&present_ms, 0.95),
        max_of(&present_ms),
        percentile_of(&total_ms, 0.5),
        percentile_of(&total_ms, 0.95),
        percentile_of(&total_ms, 0.99),
        max_of(&total_ms),
        overlay_instances,
        overlay_write_bytes,
        base_converge_ms,
        after_perf
            .full_redraws
            .saturating_sub(before_undo_perf.full_redraws),
        after_perf
            .texture_updates
            .saturating_sub(before_undo_perf.texture_updates),
        after_perf
            .task_cancellations
            .saturating_sub(before_undo_perf.task_cancellations),
        after_perf
            .progressive_starts
            .saturating_sub(before_undo_perf.progressive_starts),
        after_perf
            .partial_frames
            .saturating_sub(before_undo_perf.partial_frames),
        after_img
            .note_bytes
            .saturating_sub(before_undo_img.note_bytes),
        after_img
            .copy_bytes
            .saturating_sub(before_undo_img.copy_bytes),
        after_img
            .args_calls
            .saturating_sub(before_undo_img.args_calls),
        px,
        py,
        pixel_rgba,
        memory_fields(),
    );
    let _ = (baseline_perf, baseline_img);
    log_memory("ghost_undo_drag_end");
}
