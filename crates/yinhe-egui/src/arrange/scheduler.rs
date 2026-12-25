//! AR 单纹理世界坐标重投影与忙时复用调度。
//!
//! 只维护一张离屏纹理，不新增后台缓冲：
//! - 内容/数据与视口都一致时跳过 GPU 工作；
//! - 平移/缩放时用旧画面重投影 + 有效内容区 Clamp 顶住交互；
//! - GPU 在途时继续显示旧画面，不叠加提交；
//! - 移动中能整帧完成就直接更新；超预算且旧画面仍完整覆盖时先复用旧画面；
//! - 移动停止或旧画面即将失去覆盖时立即提交整帧，避免长期停留在旧画面；
//! - 数据失效时不再显示旧几何，等 GPU 空闲后立即绘制新内容。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use yinhe_wgpu::{GpuTimingPoll, InstanceRenderer, Uniforms};

use crate::paint_budget::{CanvasKind, SharedFrameBudget};
use crate::piano_view::progressive::{PaintPlan, TexturePlacement, ViewParams, texture_placement};
use crate::render_context::RenderContext;

/// AR 每帧 CPU 准备耗时样本（窗口重建/摘要聚合/自动化准备）。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ArrPrepSample {
    pub note_rebuilt: bool,
    pub note_total_ms: f64,
    pub note_build_ms: f64,
    pub note_summary_ms: f64,
    pub note_raw_ms: f64,
    pub note_summary_segments: u64,
    pub note_candidates: u64,
    pub note_emitted: u64,
    pub folded_ms: f64,
    pub automation_ms: f64,
}

#[derive(Clone, Copy, Debug, Default)]
struct ArrPrepAccum {
    frames: u64,
    note_rebuilds: u64,
    note_total_ms_sum: f64,
    note_total_ms_max: f64,
    note_build_ms_sum: f64,
    note_build_ms_max: f64,
    note_summary_ms_sum: f64,
    note_summary_ms_max: f64,
    note_raw_ms_sum: f64,
    note_raw_ms_max: f64,
    note_summary_segments: u64,
    note_candidates: u64,
    note_emitted: u64,
    folded_ms_sum: f64,
    folded_ms_max: f64,
    automation_ms_sum: f64,
    automation_ms_max: f64,
}

impl ArrPrepAccum {
    fn record(&mut self, p: ArrPrepSample) {
        self.frames = self.frames.saturating_add(1);
        self.note_total_ms_sum += p.note_total_ms.max(0.0);
        self.note_total_ms_max = self.note_total_ms_max.max(p.note_total_ms);
        if p.note_rebuilt {
            self.note_rebuilds = self.note_rebuilds.saturating_add(1);
            self.note_build_ms_sum += p.note_build_ms.max(0.0);
            self.note_build_ms_max = self.note_build_ms_max.max(p.note_build_ms);
            self.note_summary_ms_sum += p.note_summary_ms.max(0.0);
            self.note_summary_ms_max = self.note_summary_ms_max.max(p.note_summary_ms);
            self.note_raw_ms_sum += p.note_raw_ms.max(0.0);
            self.note_raw_ms_max = self.note_raw_ms_max.max(p.note_raw_ms);
            self.note_summary_segments = self
                .note_summary_segments
                .saturating_add(p.note_summary_segments);
            self.note_candidates = self.note_candidates.saturating_add(p.note_candidates);
            self.note_emitted = self.note_emitted.saturating_add(p.note_emitted);
        }
        self.folded_ms_sum += p.folded_ms.max(0.0);
        self.folded_ms_max = self.folded_ms_max.max(p.folded_ms);
        self.automation_ms_sum += p.automation_ms.max(0.0);
        self.automation_ms_max = self.automation_ms_max.max(p.automation_ms);
    }
}

/// AR（普通与浮动共用）累计性能快照。
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ArrPerfSnapshot {
    pub draws: u64,
    pub texture_updates: u64,
    pub exact_frames: u64,
    pub busy_reuse_frames: u64,
    pub deferred_frames: u64,
    pub gpu_ready: u64,
    pub gpu_invalid: u64,
    pub gpu_total_ms_sum: f64,
    pub last_gpu_ms: Option<f64>,
    pub prep_frames: u64,
    pub note_rebuilds: u64,
    pub note_total_ms_sum: f64,
    pub note_total_ms_max: f64,
    pub note_build_ms_sum: f64,
    pub note_build_ms_max: f64,
    pub note_summary_ms_sum: f64,
    pub note_summary_ms_max: f64,
    pub note_raw_ms_sum: f64,
    pub note_raw_ms_max: f64,
    pub note_summary_segments: u64,
    pub note_candidates: u64,
    pub note_emitted: u64,
    pub folded_ms_sum: f64,
    pub folded_ms_max: f64,
    pub automation_ms_sum: f64,
    pub automation_ms_max: f64,
}

#[derive(Clone, Copy)]
struct ArrFront {
    content_sig: u64,
    data_sig: u64,
    scene: ViewParams,
    uv_max: (f32, f32),
}

struct ArrInFlight {
    done: Arc<AtomicBool>,
}

pub(crate) struct ArrFrameRequest<'a> {
    pub render_ctx: &'a mut RenderContext,
    pub renderer: &'a mut InstanceRenderer,
    pub uniforms: &'a Uniforms,
    pub content_sig: u64,
    pub data_sig: u64,
    /// 幽灵/隐藏过滤等瞬时预览：即使指纹未变也按帧刷新当前内容。
    pub force_redraw: bool,
    /// 本次 AR 帧的 CPU 准备耗时分解。
    pub prep: ArrPrepSample,
    pub requested_physical: (u32, u32),
    pub paint_budget: &'a mut SharedFrameBudget,
}

pub(crate) struct ArrFrameOutput {
    pub paint: PaintPlan,
    pub repaint: bool,
}

#[derive(Default)]
pub(crate) struct ArrScheduler {
    front: Option<ArrFront>,
    in_flight: Option<ArrInFlight>,
    target_generation: u64,
    last_scene: Option<ViewParams>,
    /// 最近一次 AR GPU 耗时 EWMA（毫秒）；用于整帧预算判断。
    last_gpu_ms: Option<f64>,
    perf: ArrPerfSnapshot,
    prep_total: ArrPrepAccum,
    prep_window: ArrPrepAccum,
}

impl ArrScheduler {
    /// 文档切换/破坏性重置：丢弃旧画面与在途跟踪，保留已学习的 GPU 耗时。
    pub(crate) fn reset(&mut self) {
        self.front = None;
        self.in_flight = None;
        self.last_scene = None;
        self.target_generation = 0;
    }

    #[allow(dead_code)]
    pub(crate) fn perf_snapshot(&self) -> ArrPerfSnapshot {
        let mut out = self.perf;
        out.last_gpu_ms = self.last_gpu_ms;
        let p = self.prep_total;
        out.prep_frames = p.frames;
        out.note_rebuilds = p.note_rebuilds;
        out.note_total_ms_sum = p.note_total_ms_sum;
        out.note_total_ms_max = p.note_total_ms_max;
        out.note_build_ms_sum = p.note_build_ms_sum;
        out.note_build_ms_max = p.note_build_ms_max;
        out.note_summary_ms_sum = p.note_summary_ms_sum;
        out.note_summary_ms_max = p.note_summary_ms_max;
        out.note_raw_ms_sum = p.note_raw_ms_sum;
        out.note_raw_ms_max = p.note_raw_ms_max;
        out.note_summary_segments = p.note_summary_segments;
        out.note_candidates = p.note_candidates;
        out.note_emitted = p.note_emitted;
        out.folded_ms_sum = p.folded_ms_sum;
        out.folded_ms_max = p.folded_ms_max;
        out.automation_ms_sum = p.automation_ms_sum;
        out.automation_ms_max = p.automation_ms_max;
        out
    }

    fn record_prep(&mut self, prep: ArrPrepSample) {
        self.prep_total.record(prep);
        if !yinhe_memtrace::perf_probe::enabled() {
            return;
        }
        self.prep_window.record(prep);
        if self.prep_window.frames < 60 {
            return;
        }
        let p = self.prep_window;
        let rebuilds = p.note_rebuilds.max(1) as f64;
        eprintln!(
            "[yin_perf][ar_sched] frames={} note_rebuilds={} note_total_avg_ms={:.2} max_ms={:.2} note_build_avg_ms={:.2} max_ms={:.2} summary_avg_ms={:.2} max_ms={:.2} raw_avg_ms={:.2} max_ms={:.2} summary_segments={} raw_candidates={} emitted={} folded_avg_ms={:.2} max_ms={:.2} auto_avg_ms={:.2} max_ms={:.2}",
            p.frames,
            p.note_rebuilds,
            p.note_total_ms_sum / p.frames.max(1) as f64,
            p.note_total_ms_max,
            p.note_build_ms_sum / rebuilds,
            p.note_build_ms_max,
            p.note_summary_ms_sum / rebuilds,
            p.note_summary_ms_max,
            p.note_raw_ms_sum / rebuilds,
            p.note_raw_ms_max,
            p.note_summary_segments,
            p.note_candidates,
            p.note_emitted,
            p.folded_ms_sum / p.frames.max(1) as f64,
            p.folded_ms_max,
            p.automation_ms_sum / p.frames.max(1) as f64,
            p.automation_ms_max,
        );
        self.prep_window = ArrPrepAccum::default();
    }

    fn poll_timing(
        &mut self,
        renderer: &mut InstanceRenderer,
        paint_budget: &mut SharedFrameBudget,
    ) {
        match renderer.poll_gpu_timing() {
            GpuTimingPoll::Ready(t) => {
                self.perf.gpu_ready = self.perf.gpu_ready.saturating_add(1);
                self.perf.gpu_total_ms_sum += t.total_ms;
                self.last_gpu_ms = Some(match self.last_gpu_ms {
                    Some(old) => old * 0.7 + t.total_ms * 0.3,
                    None => t.total_ms,
                });
                paint_budget.record_gpu(CanvasKind::Ar, t.total_ms);
            }
            GpuTimingPoll::Invalid => {
                self.perf.gpu_invalid = self.perf.gpu_invalid.saturating_add(1);
            }
            GpuTimingPoll::Pending | GpuTimingPoll::Idle => {}
        }
    }

    fn finish_in_flight(&mut self) {
        if self
            .in_flight
            .as_ref()
            .is_some_and(|f| f.done.load(Ordering::Acquire))
        {
            self.in_flight = None;
        }
    }

    fn preview_for(&self, scene: &ViewParams) -> Option<TexturePlacement> {
        let front = self.front?;
        if front.scene.bits_eq(scene) {
            Some(TexturePlacement::identity(scene, front.uv_max))
        } else {
            texture_placement(&front.scene, scene, front.uv_max)
        }
    }

    pub(crate) fn frame(&mut self, req: ArrFrameRequest<'_>) -> ArrFrameOutput {
        let prep = req.prep;
        self.record_prep(prep);
        let _ = req.render_ctx.device().poll(wgpu::PollType::Poll);
        self.poll_timing(req.renderer, req.paint_budget);
        self.finish_in_flight();

        let target_generation = req.render_ctx.target_generation();
        if self.target_generation != target_generation {
            self.target_generation = target_generation;
            self.front = None;
            self.in_flight = None;
        }

        let (actual_w, actual_h) = req.render_ctx.actual_size();
        if actual_w == 0 || actual_h == 0 {
            return ArrFrameOutput {
                paint: PaintPlan::Blank,
                repaint: false,
            };
        }
        let uv_max = (
            (req.requested_physical.0 as f32 / actual_w as f32).min(1.0),
            (req.requested_physical.1 as f32 / actual_h as f32).min(1.0),
        );
        let scene = ViewParams::from_uniforms(req.uniforms);
        let previous_scene = self.last_scene;
        self.last_scene = Some(scene);
        let moving = previous_scene.is_some_and(|p| !p.bits_eq(&scene));

        // 数据层失效（编辑/显隐/行布局变化）：旧几何不可再展示。
        if self
            .front
            .as_ref()
            .is_some_and(|f| f.data_sig != req.data_sig)
        {
            self.front = None;
        }

        let preview = self.preview_for(&scene);
        let exact = !req.force_redraw
            && self.front.is_some_and(|f| {
                f.content_sig == req.content_sig
                    && f.data_sig == req.data_sig
                    && f.scene.bits_eq(&scene)
            });
        if exact {
            self.perf.exact_frames = self.perf.exact_frames.saturating_add(1);
            let paint = self
                .preview_for(&scene)
                .map(PaintPlan::Preview)
                .unwrap_or(PaintPlan::Blank);
            return ArrFrameOutput {
                paint,
                repaint: false,
            };
        }

        if self.in_flight.is_some() {
            self.perf.busy_reuse_frames = self.perf.busy_reuse_frames.saturating_add(1);
            let paint = preview.map(PaintPlan::Preview).unwrap_or(PaintPlan::Blank);
            return ArrFrameOutput {
                paint,
                repaint: true,
            };
        }

        let fits = match self.last_gpu_ms {
            Some(ms) => ms <= req.paint_budget.available_ms(CanvasKind::Ar),
            None => true,
        };
        let old_complete_and_covers = self.front.is_some()
            && preview.is_some_and(|p| p.has_valid_overlap() && p.covers_current_center());
        if !req.force_redraw && !fits && moving && old_complete_and_covers {
            self.perf.deferred_frames = self.perf.deferred_frames.saturating_add(1);
            return ArrFrameOutput {
                paint: preview.map(PaintPlan::Preview).unwrap_or(PaintPlan::Blank),
                repaint: true,
            };
        }

        // 绘制整帧：更新失败不存在半途回退路径，直接写入唯一目标纹理。
        req.renderer.upload_uniforms(*req.uniforms);
        let mut enc =
            req.render_ctx
                .device()
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("arrangement_frame"),
                });
        req.renderer
            .draw(&mut enc, req.render_ctx.preview_view(), actual_w, actual_h);
        req.render_ctx.queue().submit([enc.finish()]);
        req.renderer.notify_submitted();
        let done = Arc::new(AtomicBool::new(false));
        let done2 = Arc::clone(&done);
        req.render_ctx
            .queue()
            .on_submitted_work_done(move || done2.store(true, Ordering::Release));
        self.in_flight = Some(ArrInFlight { done });
        self.front = Some(ArrFront {
            content_sig: req.content_sig,
            data_sig: req.data_sig,
            scene,
            uv_max,
        });
        self.perf.draws = self.perf.draws.saturating_add(1);
        self.perf.texture_updates = self.perf.texture_updates.saturating_add(1);
        ArrFrameOutput {
            paint: PaintPlan::Preview(TexturePlacement::identity(&scene, uv_max)),
            repaint: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    use yinhe_wgpu::NoteInstance;

    fn ar_uniforms(scroll_x: f32, scroll_y: f32, ppu: f32, width: f32) -> Uniforms {
        Uniforms {
            width,
            height: 360.0,
            scroll_x,
            scroll_y,
            pixels_per_tick: ppu,
            keyboard_width: 200.0,
            mode: 2,
            key_count: 128,
            lane_height: 40.0,
            track_count: 1,
            ..Default::default()
        }
    }

    fn headless_render_state() -> Option<Arc<eframe::egui_wgpu::RenderState>> {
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
        Some(Arc::new(RenderState {
            adapter,
            available_adapters: Vec::new(),
            instance,
            device,
            queue,
            target_format: format,
            renderer: Arc::new(eframe::egui::epaint::mutex::RwLock::new(renderer)),
        }))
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
            label: Some("arr_readback"),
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
        let done = Arc::new(AtomicBool::new(false));
        let done2 = Arc::clone(&done);
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| {
            done2.store(true, Ordering::SeqCst);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        assert!(done.load(Ordering::SeqCst));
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

    type ArFixture = (
        Arc<eframe::egui_wgpu::RenderState>,
        InstanceRenderer,
        RenderContext,
        Uniforms,
        (u32, u32),
    );

    fn ar_fixture() -> Option<ArFixture> {
        let wgpu_state = headless_render_state()?;
        let mut renderer = InstanceRenderer::new(
            wgpu_state.device.clone(),
            wgpu_state.queue.clone(),
            wgpu_state.target_format,
        );
        renderer.upload_track_colors(&[[0.8, 0.2, 0.2, 1.0]]);
        renderer.upload_track_mask(&[true]);
        renderer.upload_track_selected(&std::collections::HashSet::new());
        renderer.upload_track_offsets(&[0.0]);
        renderer.upload_row_heights(&[40.0]);
        renderer.ensure_layers(1);
        renderer.upload_note_layer(0, 1, |out| {
            for i in 0..120u32 {
                let start = i * 3;
                out.push(NoteInstance {
                    start_tick: start,
                    end_tick: start + 20,
                    packed: NoteInstance::pack(60, 0, 100),
                });
            }
        });
        let viewport = (320u32, 200u32);
        let ctx = RenderContext::from_render_state(Arc::clone(&wgpu_state), viewport.0, viewport.1);
        let mut base = Uniforms {
            width: 320.0,
            height: 200.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
            pixels_per_tick: 1.0,
            keyboard_width: 60.0,
            mode: 2,
            key_count: 128,
            lane_height: 40.0,
            track_count: 1,
            ..Default::default()
        };
        base.min_border_width = 1.0;
        Some((wgpu_state, renderer, ctx, base, viewport))
    }

    #[allow(clippy::too_many_arguments)]
    fn run_ar_frame(
        scheduler: &mut ArrScheduler,
        renderer: &mut InstanceRenderer,
        render_ctx: &mut RenderContext,
        budget: &mut SharedFrameBudget,
        uniforms: &Uniforms,
        viewport: (u32, u32),
        content_sig: u64,
        data_sig: u64,
        force_redraw: bool,
    ) -> ArrFrameOutput {
        budget.begin_frame();
        scheduler.frame(ArrFrameRequest {
            render_ctx,
            renderer,
            uniforms,
            content_sig,
            data_sig,
            force_redraw,
            prep: ArrPrepSample::default(),
            requested_physical: viewport,
            paint_budget: budget,
        })
    }

    #[test]
    fn ar_texture_placement_handles_zero_key_height_and_scroll() {
        let old = ViewParams::from_uniforms(&ar_uniforms(10.0, 80.0, 0.1, 1280.0));
        let new = ViewParams::from_uniforms(&ar_uniforms(50.0, 120.0, 0.2, 1280.0));
        let p = texture_placement(&old, &new, (1.0, 1.0)).expect("AR 平移/缩放应可重投影");
        // x: 时间缩放 2x；旧竖线 x=0 映射到新坐标：
        // 200*(1-2) + 10*2 - 50 = -230。
        let expected_min_x = 200.0 * (1.0 - 2.0) + 10.0 * 2.0 - 50.0;
        assert!((p.min_x - expected_min_x).abs() < 1e-3, "min_x={}", p.min_x);
        // y: 轨道像素坐标仅平移，不随 key_height=0 缩放。
        assert!((p.min_y - (80.0 - 120.0)).abs() < 1e-3);
        assert!((p.size_y - 360.0).abs() < 1e-3);
    }

    #[test]
    fn overlap_detects_when_old_view_no_longer_covers_any_current_content() {
        let old = ViewParams::from_uniforms(&ar_uniforms(0.0, 0.0, 1.0, 1000.0));
        let same = texture_placement(&old, &old, (1.0, 1.0)).unwrap();
        assert!(same.has_valid_overlap());
        // 轻微平移仍与旧画面有重叠：可继续重投影复用。
        let slightly = ViewParams::from_uniforms(&ar_uniforms(300.0, 0.0, 1.0, 1000.0));
        let partial = texture_placement(&old, &slightly, (1.0, 1.0)).unwrap();
        assert!(partial.has_valid_overlap());
        // 平移超过一个视口：旧画面完全失去覆盖，必须推进新画面。
        let far = ViewParams::from_uniforms(&ar_uniforms(1200.0, 0.0, 1.0, 1000.0));
        let lost = texture_placement(&old, &far, (1.0, 1.0)).unwrap();
        assert!(
            !lost.has_valid_overlap(),
            "旧画面与当前视口无重叠时必须推进新画面"
        );
    }

    #[test]
    fn scheduler_reprojects_reuses_busy_and_matches_full_draw_after_pan_zoom() {
        let Some((wgpu_state, mut renderer, mut ctx, base, viewport)) = ar_fixture() else {
            return;
        };
        let device = wgpu_state.device.clone();
        let queue = wgpu_state.queue.clone();
        let mut scheduler = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();

        // 首次绘制完整画面。
        let out = run_ar_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            11,
            7,
            false,
        );
        assert!(matches!(out.paint, PaintPlan::Preview(_)));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        assert_eq!(scheduler.perf_snapshot().draws, 1);
        let first_pixels = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert!(
            first_pixels
                .iter()
                .any(|px| px[0] > 8 || px[1] > 8 || px[2] > 8),
            "AR 首帧应画出音符"
        );

        // 相同内容与视口：跳过 GPU，只显示现有纹理。
        let out = run_ar_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            11,
            7,
            false,
        );
        assert!(matches!(out.paint, PaintPlan::Preview(_)));
        assert!(!out.repaint);
        assert_eq!(scheduler.perf_snapshot().draws, 1);

        // 预算不够且正在移动：复用旧完整画面重投影，不提交新帧。
        scheduler.last_gpu_ms = Some(1000.0);
        let mut moved = base;
        moved.scroll_x = 10.0;
        let out = run_ar_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &moved,
            viewport,
            11,
            7,
            false,
        );
        assert!(matches!(out.paint, PaintPlan::Preview(_)));
        assert!(out.repaint, "复用旧画面期间应请求下一帧以捕捉停止时刻");
        assert_eq!(scheduler.perf_snapshot().draws, 1);
        let deferred_pixels =
            read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);
        assert_eq!(
            deferred_pixels, first_pixels,
            "重投影复用期间不能改写/清空旧纹理"
        );

        // 同视口下一帧表示移动已停止：即使估算超预算也要立即推进新画面。
        let out = run_ar_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &moved,
            viewport,
            11,
            7,
            false,
        );
        assert!(matches!(out.paint, PaintPlan::Preview(_)));
        assert_eq!(scheduler.perf_snapshot().draws, 2);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());

        // GPU 在途：新视口请求只显示旧画面并请求下一帧，不叠加提交。
        scheduler.in_flight = Some(ArrInFlight {
            done: Arc::new(AtomicBool::new(false)),
        });
        let mut moved2 = base;
        moved2.scroll_x = 20.0;
        let out = run_ar_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &moved2,
            viewport,
            11,
            7,
            false,
        );
        assert!(matches!(out.paint, PaintPlan::Preview(_)));
        assert!(out.repaint);
        assert_eq!(scheduler.perf_snapshot().draws, 2);

        // 数据失效且 GPU 仍忙：不得显示旧几何。
        scheduler.in_flight = Some(ArrInFlight {
            done: Arc::new(AtomicBool::new(false)),
        });
        let out = run_ar_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &moved2,
            viewport,
            11,
            8,
            false,
        );
        assert!(matches!(out.paint, PaintPlan::Blank));
        assert!(out.repaint);

        // 数据失效但 GPU 空闲：立即绘制新数据。
        scheduler.in_flight = None;
        scheduler.last_gpu_ms = Some(0.1);
        let out = run_ar_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &moved2,
            viewport,
            11,
            8,
            false,
        );
        assert!(matches!(out.paint, PaintPlan::Preview(_)));
        assert_eq!(scheduler.perf_snapshot().draws, 3);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());

        // 平移 + 缩放后停稳：最终像素与同视口完整绘制逐像素一致。
        scheduler.in_flight = None;
        scheduler.last_gpu_ms = Some(0.1);
        let mut final_u = base;
        final_u.scroll_x = 80.0;
        final_u.scroll_y = 12.0;
        final_u.pixels_per_tick = 0.5;
        let out = run_ar_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &final_u,
            viewport,
            11,
            8,
            false,
        );
        assert!(matches!(out.paint, PaintPlan::Preview(_)));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let got = read_rgba(&device, &queue, ctx.front_texture(), viewport.0, viewport.1);

        let reference = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ar_reference"),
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
        let diff = got.iter().zip(want.iter()).filter(|(a, b)| a != b).count();
        assert_eq!(diff, 0, "AR 重投影/整帧更新后应与完整绘制逐像素一致");
    }
    /// 持续移动且超预算时，旧画面中心离开覆盖范围后必须立即推进新帧，
    /// 不能无限复用旧纹理。
    #[test]
    fn scheduler_advances_when_view_center_leaves_old_coverage() {
        let Some((wgpu_state, mut renderer, mut ctx, base, viewport)) = ar_fixture() else {
            return;
        };
        let device = wgpu_state.device.clone();
        let mut scheduler = ArrScheduler::default();
        let mut budget = SharedFrameBudget::default();
        let _ = run_ar_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &base,
            viewport,
            11,
            7,
            false,
        );
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        assert_eq!(scheduler.perf_snapshot().draws, 1);

        scheduler.last_gpu_ms = Some(1000.0);
        let mut shifted = base;
        shifted.scroll_x = 10.0;
        let out = run_ar_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &shifted,
            viewport,
            11,
            7,
            false,
        );
        assert_eq!(scheduler.perf_snapshot().draws, 1, "小幅移动仍可复用旧画面");
        assert!(matches!(out.paint, PaintPlan::Preview(_)));

        // 移到半个视口外：与旧画面仍有部分重叠，但当前视口中心已不在旧覆盖内。
        shifted.scroll_x = 150.0;
        let out = run_ar_frame(
            &mut scheduler,
            &mut renderer,
            &mut ctx,
            &mut budget,
            &shifted,
            viewport,
            11,
            7,
            false,
        );
        assert_eq!(
            scheduler.perf_snapshot().draws,
            2,
            "视口中心离开旧覆盖范围必须推进新画面"
        );
        assert!(matches!(out.paint, PaintPlan::Preview(_)));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
}
