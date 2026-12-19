//! CPU Cull 与 GPU Cull 退役对照基准（实验性 ignored 测试，不改生产路径）。
//!
//! 两套路径使用同一份已解析 MIDI、同一视口/缩放/操作序列与相同绘制 uniform：
//! - CPU Cull：`NoteLayerCache::update` + `InstanceRenderer::upload_note_layer` + legacy draw
//! - GPU Cull：生产 `gpu_upload::upload` 状态机 + 全曲缓存 draw（compute cull / 摘要层）
//!
//! 运行（每首曲目单独进程，测试时间控制在 120s 内）：
//!   YIN_RETIRE_MIDI=/Users/jieneng/Music/MIDIs/start.mid \
//!     cargo test -p yinhe-egui --release retirement_bench -- --ignored --nocapture
//!
//! 可选环境变量：
//!   YIN_RETIRE_LABEL            输出标签（默认用文件名）
//!   YIN_RETIRE_ROUNDS           稳态/短序列轮数（默认 5）
//!   YIN_RETIRE_SCENARIOS        逗号分隔，默认
//!                               cold,steady,zoom,scroll,jump,playback,edit,track
//!   YIN_RETIRE_DENSE_TICK       密集区左沿 tick（默认按文件名/中点推断）
//!   YIN_RETIRE_TRACK            轨道显隐测试用的轨道索引（默认 1）
//!   YIN_RETIRE_SKIP_GPU         =1 只跑 CPU 侧（调试用）

use std::collections::HashSet;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use wgpu::{
    Device, Features, Instance, InstanceDescriptor, Queue, Texture, TextureFormat, TextureUsages,
    TextureView,
};
use yinhe_core::{Selection, YinModel};
use yinhe_types::{KEY_COUNT, NoteSource, Orientation, PianoRollView, TimelineViewBase};

use yinhe_wgpu::{
    InstanceRenderer, NoteBufferKey, NoteCacheParams, NoteLayerCache, SUMMARY_BLOCK_TICKS,
    Uniforms, build_all_notes, build_summary_from_source, hash_bools, hash_hidden, plan_window,
    select_summary_level,
};

use super::{GpuUploadState, HiddenKeyMask, hidden_key_mask, upload};

pub(super) const WIDTH: u32 = 1536;
pub(super) const HEIGHT: u32 = 1024;
pub(super) const KEY_HEIGHT: f32 = 8.0;
const FRAME_MS: f64 = 1000.0 / 60.0;

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn elapsed_ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1e3
}

fn stats(values: &[f64]) -> (f64, f64, f64) {
    if values.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let p50 = sorted[sorted.len() / 2];
    let p95 = sorted[((sorted.len() as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(sorted.len() - 1)];
    (p50, p95, *sorted.last().unwrap())
}

fn current_rss_mb() -> f64 {
    let pid = std::process::id().to_string();
    let Ok(out) = Command::new("ps").args(["-o", "rss=", "-p", &pid]).output() else {
        return 0.0;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    text.trim()
        .parse::<f64>()
        .map(|kb| kb / 1024.0)
        .unwrap_or(0.0)
}

struct RssPeak {
    stop: Arc<std::sync::atomic::AtomicBool>,
    peak_bytes: Arc<std::sync::atomic::AtomicU64>,
    handle: std::thread::JoinHandle<()>,
}

impl RssPeak {
    fn start() -> Self {
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        let stop = Arc::new(AtomicBool::new(false));
        let peak = Arc::new(AtomicU64::new(0));
        let stop2 = Arc::clone(&stop);
        let peak2 = Arc::clone(&peak);
        let handle = std::thread::Builder::new()
            .name("retire-rss".into())
            .spawn(move || {
                let Ok(pid) = sysinfo::get_current_pid() else {
                    return;
                };
                let Ok(mut sys) = sysinfo::System::new() else {
                    return;
                };
                while !stop2.load(Ordering::Relaxed) {
                    let _ = sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
                    if let Some(proc) = sys.process(pid) {
                        peak2.fetch_max(proc.memory(), Ordering::Relaxed);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
            .ok();
        Self {
            stop,
            peak_bytes: peak,
            handle: handle.unwrap(),
        }
    }

    fn finish(self) -> f64 {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = self.handle.join();
        self.peak_bytes.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1_048_576.0
    }
}

fn gpu_mb() -> f64 {
    yinhe_memtrace::gpu_resource_bytes() as f64 / 1_048_576.0
}

pub(super) fn headless_device() -> Option<(Device, Queue)> {
    let instance = Instance::new(InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    let desc = wgpu::DeviceDescriptor {
        required_features: adapter.features() & Features::INDIRECT_FIRST_INSTANCE,
        ..Default::default()
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&desc)).ok()?;
    Some((device, queue))
}

pub(super) fn read_rgba(
    device: &Device,
    queue: &Queue,
    texture: &Texture,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let bytes_per_row = width * 4;
    let aligned_row = bytes_per_row.div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("retire_readback"),
        size: (aligned_row * height) as u64,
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
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done2 = done.clone();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| {
        done2.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll failed");
    assert!(done.load(std::sync::atomic::Ordering::SeqCst));
    let mapped = buffer.slice(..).get_mapped_range().expect("readback map");
    let mut out = Vec::with_capacity((width * height * 4) as usize);
    for row in 0..height {
        let start = row as usize * aligned_row as usize;
        out.extend_from_slice(&mapped[start..start + bytes_per_row as usize]);
    }
    drop(mapped);
    buffer.unmap();
    out
}

pub(super) fn diff_images(a: &[u8], b: &[u8]) -> (usize, usize) {
    let mut bytes = 0usize;
    let mut pixels = 0usize;
    for (pa, pb) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
        if pa != pb {
            pixels += 1;
            bytes += pa.iter().zip(pb).filter(|(x, y)| x != y).count();
        }
    }
    (bytes, pixels)
}

pub(super) fn make_target(device: &Device, format: TextureFormat) -> (Texture, TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("retire_target"),
        size: wgpu::Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    (texture, view)
}

pub(super) fn make_view(ppu: f32, scroll_x: f32) -> PianoRollView {
    PianoRollView {
        base: TimelineViewBase {
            pixels_per_tick: ppu,
            scroll_x,
            scroll_y: 0.0,
            left_panel_width: 0.0,
            dirty: true,
            track_panel_row_height: 40.0,
            track_panel_scroll_y: 0.0,
            follow_target: None,
            follow_anim_start: 0.0,
            follow_anim_elapsed: 0.0,
        },
        key_height: KEY_HEIGHT,
        viewport_h: HEIGHT as f32,
        main_size: WIDTH as f32,
        orientation: Orientation::Horizontal,
        layout: yinhe_types::PitchLayout::default(),
        scope_ticks: None,
        scope_viewport_w: 0.0,
        square_lock_ticks: None,
    }
}

pub(super) fn make_uniforms(view: &PianoRollView, track_count: usize) -> Uniforms {
    Uniforms {
        width: WIDTH as f32,
        height: HEIGHT as f32,
        scroll_x: view.base.scroll_x,
        scroll_y: view.base.scroll_y,
        pixels_per_tick: view.base.pixels_per_tick,
        key_height: view.key_height,
        keyboard_width: view.base.left_panel_width,
        mode: 1,
        note_outline: 1,
        track_count: track_count as u32,
        dark_theme: 1,
        velocity_fill_mode: 0,
        ..Default::default()
    }
}

pub(super) fn empty_selection_uniform() -> yinhe_wgpu::vertex::SelectionUniform {
    yinhe_wgpu::vertex::SelectionUniform {
        rects: [[0; 4]; yinhe_wgpu::vertex::MAX_SEL_RECTS * 2],
    }
}

pub(super) fn make_colors(count: usize) -> Vec<[f32; 4]> {
    (0..count.max(1))
        .map(|i| {
            let f = (i % 16) as f32 / 16.0;
            [0.25 + f * 0.6, 0.5, 1.0 - f * 0.5, 1.0]
        })
        .collect()
}

#[derive(Clone, Copy, Default)]
pub(super) struct FrameMetrics {
    pub(super) prepare: Duration,
    /// 独立 CPU 复制/扁平拼接耗时（CPU 路径所有权移交后为 0）。
    pub(super) copy: Duration,
    pub(super) upload: Duration,
    /// UI 线程命令录制+提交耗时（不含等待 GPU 完成）。
    pub(super) draw: Duration,
    /// device.poll 等待 GPU 完成耗时（基准同步帧口径）。
    pub(super) wait: Duration,
    pub(super) changed: bool,
    pub(super) instances: usize,
    /// CPU 侧 Prepared 字节（移交/构建的实例字节）。
    pub(super) upload_prepared_bytes: u64,
    /// 实际 queue.write_buffer 音符数据字节/总字节/调用次数。
    pub(super) upload_note_bytes: u64,
    pub(super) upload_summary_bytes: u64,
    /// GPU 内 copy_buffer_to_buffer 搬移字节/调用次数（增量编辑 buffer 重构）。
    pub(super) upload_copy_bytes: u64,
    pub(super) upload_copy_calls: u32,
    pub(super) upload_write_bytes: u64,
    pub(super) upload_write_calls: u32,
}

impl FrameMetrics {
    pub(super) fn total(&self) -> Duration {
        self.prepare + self.copy + self.upload + self.draw + self.wait
    }
}

pub(super) struct CpuPath {
    cache: NoteLayerCache,
    renderer: InstanceRenderer,
    target: Texture,
    target_view: TextureView,
    last_instances: usize,
    lod_enabled: bool,
}

impl CpuPath {
    pub(super) fn set_lod_enabled(&mut self, enabled: bool) {
        self.lod_enabled = enabled;
    }

    pub(super) fn readback(&self, device: &Device, queue: &Queue) -> Vec<u8> {
        read_rgba(device, queue, &self.target, WIDTH, HEIGHT)
    }

    pub(super) fn draw_diag(&self) -> (u32, u32) {
        (
            self.renderer.last_draw_calls(),
            self.renderer.last_draw_entries(),
        )
    }

    pub(super) fn new(
        device: &Device,
        queue: &Queue,
        format: TextureFormat,
        colors: &[[f32; 4]],
    ) -> Self {
        let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);
        renderer.upload_track_colors(colors);
        renderer.upload_selection(&empty_selection_uniform());
        let (target, target_view) = make_target(device, format);
        Self {
            cache: NoteLayerCache::new(1),
            renderer,
            target,
            target_view,
            last_instances: 0,
            lod_enabled: true,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn frame(
        &mut self,
        device: &Device,
        queue: &Queue,
        model: &dyn NoteSource,
        view: &PianoRollView,
        uniforms: Uniforms,
        track_visible: &[bool],
        track_selected: &HashSet<u16>,
        hidden_notes: &HashSet<(u16, u32, u8)>,
        selection: &Selection,
        revisions: &[u64; KEY_COUNT],
    ) -> FrameMetrics {
        let t = Instant::now();
        let changed = self.cache.update(&NoteCacheParams {
            midi: model,
            view,
            width: WIDTH as f32,
            height: HEIGHT as f32,
            track_visible,
            track_selected,
            hidden_notes,
            hidden_hash: hash_hidden(hidden_notes),
            selection: Some(selection),
            note_revisions: revisions,
            lod_enabled: self.lod_enabled,
            source_tag: 1,
        });
        let prepare = t.elapsed();
        let mut upload = Duration::ZERO;
        let mut upload_prepared_bytes = 0u64;
        let mut upload_note_bytes = 0u64;
        let mut upload_write_bytes = 0u64;
        let mut upload_write_calls = 0u32;
        if changed {
            let instances = self.cache.take_instances();
            self.last_instances = instances.len();
            let key = self.cache.cache_key();
            let t = Instant::now();
            // 与桌面 render_thread 一致：所有权移交 + LayerSlot dirty_bytes 差分上传。
            self.renderer.upload_owned_notes(0, key, instances);
            upload = t.elapsed();
            if let Some(stats) = self.renderer.note_layer_upload_stats(0) {
                upload_prepared_bytes = stats.prepared_bytes;
                upload_note_bytes = stats.write_bytes;
                upload_write_bytes = stats.write_bytes;
                upload_write_calls = stats.write_calls;
            }
        }
        let stats_before = self.renderer.gpu_upload_stats();
        let t = Instant::now();
        self.renderer.upload_uniforms(uniforms);
        upload += t.elapsed();
        let stats_after = self.renderer.gpu_upload_stats();
        upload_write_bytes += stats_after
            .total_bytes()
            .saturating_sub(stats_before.total_bytes());
        upload_write_calls += stats_after
            .total_calls()
            .saturating_sub(stats_before.total_calls());
        let t = Instant::now();
        let mut enc = device.create_command_encoder(&Default::default());
        self.renderer
            .draw(&mut enc, &self.target_view, WIDTH, HEIGHT);
        queue.submit([enc.finish()]);
        let draw = t.elapsed();
        let t = Instant::now();
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll failed");
        let wait = t.elapsed();
        FrameMetrics {
            prepare,
            copy: Duration::ZERO,
            upload,
            draw,
            wait,
            changed,
            instances: self.last_instances,
            upload_prepared_bytes,
            upload_note_bytes,
            upload_summary_bytes: 0,
            upload_copy_bytes: 0,
            upload_copy_calls: 0,
            upload_write_bytes,
            upload_write_calls,
        }
    }
}

#[derive(Default)]
pub(super) struct GpuInitMetrics {
    pub(super) build_notes: f64,
    pub(super) upload_notes: f64,
    pub(super) build_summaries: f64,
    pub(super) upload_summaries: f64,
    pub(super) notes_count: usize,
    pub(super) summary_count: usize,
    /// (block_ticks, 段数, 构建 ms) 共共享档位列表长度档。
    pub(super) summary_levels: Vec<(u32, usize, f64)>,
    /// 全量驻留的 visible+args 工作区容量（chunk*256*4B + chunk*40B）。
    /// 供「局部工作区」估算：全曲工作区 - 当前候选工作区。
    pub(super) workspace_bytes: u64,
    /// 音符/摘要数据缓冲按 per-key max(bytes,4096) 的实际分配量。
    pub(super) payload_buffer_bytes: u64,
}

pub(super) struct GpuPath {
    renderer: InstanceRenderer,
    target: Texture,
    target_view: TextureView,
    last_cull_revision: u64,
    last_cull_revision_only: u64,
    last_hidden_hash: u64,
    last_tv_hash: u64,
    last_hidden_keys: HiddenKeyMask,
    lod_enabled: bool,
}

impl GpuPath {
    pub(super) fn set_lod_enabled(&mut self, enabled: bool) {
        self.lod_enabled = enabled;
    }

    pub(super) fn readback(&self, device: &Device, queue: &Queue) -> Vec<u8> {
        read_rgba(device, queue, &self.target, WIDTH, HEIGHT)
    }

    pub(super) fn draw_diag(&self) -> (u32, u32) {
        (
            self.renderer.last_draw_calls(),
            self.renderer.last_draw_entries(),
        )
    }

    pub(super) fn candidate_capacity(&self) -> u32 {
        self.renderer.last_dispatched_candidate_capacity()
    }

    pub(super) fn summary_levels_ready(&self) -> Vec<bool> {
        (0..yinhe_wgpu::SUMMARY_BLOCK_TICKS.len())
            .map(|l| self.renderer.summary_level_ready(l))
            .collect()
    }

    pub(super) fn lod_block(&self) -> Option<u32> {
        self.renderer.lod_block()
    }

    pub(super) fn gpu_stats(&self) -> yinhe_wgpu::GpuUploadStats {
        self.renderer.gpu_upload_stats()
    }

    pub(super) fn workspace_stats(&self) -> yinhe_wgpu::CullWorkspaceStats {
        self.renderer.cull_workspace_stats()
    }

    pub(super) fn new(
        device: &Device,
        queue: &Queue,
        format: TextureFormat,
        colors: &[[f32; 4]],
    ) -> Self {
        Self::new_with_local_workspace(device, queue, format, colors, false)
    }

    pub(super) fn new_with_local_workspace(
        device: &Device,
        queue: &Queue,
        format: TextureFormat,
        colors: &[[f32; 4]],
        local_workspace: bool,
    ) -> Self {
        let mut renderer = InstanceRenderer::new_with_summary_blocks_and_workspace(
            device.clone(),
            queue.clone(),
            format,
            &yinhe_wgpu::SUMMARY_BLOCK_TICKS,
            local_workspace,
        );
        renderer.upload_track_colors(colors);
        renderer.upload_selection(&empty_selection_uniform());
        let (target, target_view) = make_target(device, format);
        Self {
            renderer,
            target,
            target_view,
            last_cull_revision: 0,
            last_cull_revision_only: 0,
            last_hidden_hash: 0,
            last_tv_hash: 0,
            last_hidden_keys: [0; KEY_COUNT / 64],
            lod_enabled: true,
        }
    }

    fn init_timed(
        &mut self,
        model: &Arc<YinModel>,
        revisions: &[u64; KEY_COUNT],
        track_visible: &[bool],
        hidden_notes: &HashSet<(u16, u32, u8)>,
        revision: u64,
        lod_enabled: bool,
    ) -> GpuInitMetrics {
        self.init_timed_source(
            model.as_ref(),
            revisions,
            track_visible,
            hidden_notes,
            revision,
            lod_enabled,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn init_timed_source(
        &mut self,
        model: &dyn NoteSource,
        revisions: &[u64; KEY_COUNT],
        track_visible: &[bool],
        hidden_notes: &HashSet<(u16, u32, u8)>,
        revision: u64,
        lod_enabled: bool,
    ) -> GpuInitMetrics {
        let mut metrics = GpuInitMetrics::default();
        let t = Instant::now();
        // 与生产一致：原始层不再按 track_visible 过滤（GPU mask 动态过滤），
        // 摘要从音符源按当前可见性完整块构建。
        let (notes, offsets) = build_all_notes(model, hidden_notes, &[]);
        metrics.build_notes = elapsed_ms(t);
        metrics.notes_count = notes.len();
        let per_key_workspace = |offs: &[u32; KEY_COUNT + 1]| -> u64 {
            (0..KEY_COUNT)
                .map(|k| {
                    let n = offs[k + 1].saturating_sub(offs[k]) as u64;
                    let chunks = n.div_ceil(256);
                    chunks * (256 * 4 + 40)
                })
                .sum()
        };
        let per_key_payload = |offs: &[u32; KEY_COUNT + 1]| -> u64 {
            (0..KEY_COUNT)
                .map(|k| {
                    let n = offs[k + 1].saturating_sub(offs[k]) as u64;
                    if n == 0 { 0 } else { (n * 12).max(4096) }
                })
                .sum()
        };
        metrics.workspace_bytes = per_key_workspace(&offsets);
        metrics.payload_buffer_bytes = per_key_payload(&offsets);

        let t = Instant::now();
        self.renderer
            .upload_all_notes_for_cull(&notes, &offsets, revisions);
        metrics.upload_notes = elapsed_ms(t);

        if lod_enabled {
            let mut summaries = Vec::with_capacity(SUMMARY_BLOCK_TICKS.len());
            let mut levels = Vec::with_capacity(SUMMARY_BLOCK_TICKS.len());
            let t_all = Instant::now();
            for &block in &SUMMARY_BLOCK_TICKS {
                let t = Instant::now();
                let (summary, summary_offsets) =
                    build_summary_from_source(model, block, track_visible, hidden_notes);
                levels.push((block, summary.len(), elapsed_ms(t)));
                metrics.workspace_bytes += per_key_workspace(&summary_offsets);
                metrics.payload_buffer_bytes += per_key_payload(&summary_offsets);
                summaries.push((summary, summary_offsets));
            }
            metrics.build_summaries = elapsed_ms(t_all);
            metrics.summary_levels = levels;
            metrics.summary_count = summaries.iter().map(|(s, _)| s.len()).sum();
            let t = Instant::now();
            self.renderer.upload_summary_for_cull(&summaries);
            metrics.upload_summaries = elapsed_ms(t);
        } else {
            metrics.build_summaries = 0.0;
            metrics.upload_summaries = 0.0;
        }

        self.renderer.upload_track_mask(track_visible);
        self.renderer.upload_track_selected(&HashSet::new());
        let hidden_hash = hash_hidden(hidden_notes);
        let tv_hash = hash_bools(track_visible);
        self.last_cull_revision =
            NoteBufferKey::from_hashes(revision, tv_hash, hidden_hash).value();
        self.last_cull_revision_only = revision;
        self.last_hidden_hash = hidden_hash;
        self.last_tv_hash = tv_hash;
        self.last_hidden_keys = hidden_key_mask(hidden_notes);
        metrics
    }

    #[allow(clippy::too_many_arguments)]
    fn frame(
        &mut self,
        device: &Device,
        queue: &Queue,
        model: &Arc<YinModel>,
        uniforms: Uniforms,
        revision: u64,
        revisions: &[u64; KEY_COUNT],
        track_visible: &[bool],
        track_selected: &HashSet<u16>,
        hidden_notes: &HashSet<(u16, u32, u8)>,
    ) -> FrameMetrics {
        self.frame_with_source(
            device,
            queue,
            model.as_ref(),
            Some(model),
            uniforms,
            revision,
            revisions,
            track_visible,
            track_selected,
            hidden_notes,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn frame_with_source(
        &mut self,
        device: &Device,
        queue: &Queue,
        model: &dyn NoteSource,
        _midi_arc: Option<&Arc<YinModel>>,
        uniforms: Uniforms,
        revision: u64,
        revisions: &[u64; KEY_COUNT],
        track_visible: &[bool],
        track_selected: &HashSet<u16>,
        hidden_notes: &HashSet<(u16, u32, u8)>,
    ) -> FrameMetrics {
        self.frame_with_source_pending(
            device,
            queue,
            model,
            _midi_arc,
            uniforms,
            revision,
            revisions,
            track_visible,
            track_selected,
            hidden_notes,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn frame_with_source_pending(
        &mut self,
        device: &Device,
        queue: &Queue,
        model: &dyn NoteSource,
        _midi_arc: Option<&Arc<YinModel>>,
        uniforms: Uniforms,
        revision: u64,
        revisions: &[u64; KEY_COUNT],
        track_visible: &[bool],
        track_selected: &HashSet<u16>,
        hidden_notes: &HashSet<(u16, u32, u8)>,
        pending_note_deltas: Option<&mut Vec<yinhe_editor_core::history::NoteDelta>>,
    ) -> FrameMetrics {
        let tv_hash = hash_bools(track_visible);
        let hidden_hash = hash_hidden(hidden_notes);
        let stats_before = self.renderer.gpu_upload_stats();
        let t = Instant::now();
        upload(GpuUploadState {
            pianoroll: &mut self.renderer,
            midi: Some(model),
            revision,
            note_revisions: revisions,
            lod_enabled: self.lod_enabled,
            track_visible,
            track_selected,
            hidden_notes,
            tv_hash,
            hidden_hash,
            last_cull_revision: &mut self.last_cull_revision,
            last_cull_revision_only: &mut self.last_cull_revision_only,
            last_hidden_hash: &mut self.last_hidden_hash,
            last_tv_hash: &mut self.last_tv_hash,
            last_hidden_keys: &mut self.last_hidden_keys,
            cancel: None,
            pending_note_deltas,
        });
        let mut upload_time = t.elapsed();
        let t = Instant::now();
        self.renderer.upload_uniforms(uniforms);
        upload_time += t.elapsed();
        let t = Instant::now();
        let mut enc = device.create_command_encoder(&Default::default());
        self.renderer
            .draw(&mut enc, &self.target_view, WIDTH, HEIGHT);
        queue.submit([enc.finish()]);
        let draw = t.elapsed();
        let t = Instant::now();
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll failed");
        let wait = t.elapsed();
        let stats_after = self.renderer.gpu_upload_stats();
        FrameMetrics {
            prepare: Duration::ZERO,
            copy: Duration::ZERO,
            upload: upload_time,
            draw,
            wait,
            changed: false,
            instances: 0,
            upload_prepared_bytes: 0,
            upload_note_bytes: stats_after
                .note_bytes
                .saturating_sub(stats_before.note_bytes),
            upload_summary_bytes: stats_after
                .summary_bytes
                .saturating_sub(stats_before.summary_bytes),
            upload_copy_bytes: stats_after
                .copy_bytes
                .saturating_sub(stats_before.copy_bytes),
            upload_copy_calls: stats_after
                .copy_calls
                .saturating_sub(stats_before.copy_calls),
            upload_write_bytes: stats_after
                .total_bytes()
                .saturating_sub(stats_before.total_bytes()),
            upload_write_calls: stats_after
                .total_calls()
                .saturating_sub(stats_before.total_calls()),
        }
    }

    pub(super) fn is_settled(
        &self,
        revision: u64,
        revisions: &[u64; KEY_COUNT],
        track_visible: &[bool],
        hidden_notes: &HashSet<(u16, u32, u8)>,
    ) -> bool {
        let _ = revisions;
        let expected = NoteBufferKey::from_hashes(
            revision,
            hash_bools(track_visible),
            hash_hidden(hidden_notes),
        )
        .value();
        self.last_cull_revision == expected
    }

    pub(super) fn rebuild_uploading(&self) -> bool {
        false
    }
}

fn dense_tick_for(path: &str, model: &YinModel) -> f32 {
    if let Ok(v) = std::env::var("YIN_RETIRE_DENSE_TICK")
        && let Ok(v) = v.parse::<f32>()
    {
        return v;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    let known = if name.contains("start.mid") {
        Some(3_068_928.0)
    } else if name.contains("Reptilian") {
        Some(506_880.0)
    } else if name.contains("Ouranos") {
        Some(1_196_544.0)
    } else if name.starts_with("5K") {
        Some(1_142_784.0)
    } else if name.contains("Night Voyager") {
        Some(1_680_384.0)
    } else if name.contains("恭喜发财") {
        Some(923_136.0)
    } else {
        None
    };
    known.unwrap_or(model.tick_length as f32 * 0.5)
}

fn find_dense_note(model: &YinModel, dense_left: f32, span: f32) -> Option<(u16, u32, u8)> {
    let lo = dense_left.max(0.0) as u32;
    let hi = (dense_left + span).max(0.0) as u32;
    for key in 0u8..128 {
        if let Some(note) = model.key_notes_in_range(key, lo, hi).next() {
            return Some((note.track, note.start_tick, key));
        }
    }
    None
}

fn scenarios_filter() -> HashSet<String> {
    let raw = std::env::var("YIN_RETIRE_SCENARIOS")
        .unwrap_or_else(|_| "cold,steady,zoom,scroll,jump,playback,edit,track".to_string());
    raw.split(',').map(|s| s.trim().to_string()).collect()
}

#[test]
#[ignore]
fn retirement_bench() {
    let path = std::env::var("YIN_RETIRE_MIDI")
        .unwrap_or_else(|_| "/Users/jieneng/Music/MIDIs/start.mid".to_string());
    let label = std::env::var("YIN_RETIRE_LABEL").unwrap_or_else(|_| {
        path.rsplit('/')
            .next()
            .unwrap_or(&path)
            .trim_end_matches(".mid")
            .to_string()
    });
    let scenarios = scenarios_filter();
    let rounds = env_usize("YIN_RETIRE_ROUNDS", 5);
    let skip_gpu = std::env::var("YIN_RETIRE_SKIP_GPU").is_ok_and(|v| v == "1");
    let track_idx = env_usize("YIN_RETIRE_TRACK", 1);

    println!("== {label} ==");
    println!("文件: {path}");
    let rss_before_parse = current_rss_mb();
    let t = Instant::now();
    let model = Arc::new(yinhe_midi::parse_path(&path).expect("解析 MIDI 失败"));
    let parse_ms = elapsed_ms(t);
    let rss_after_parse = current_rss_mb();
    let tick_length = model.tick_length.max(1);
    println!(
        "解析 {parse_ms:.1}ms，音符 {}，轨道 {}，tick {}，线程 {}，RSS {:.0}→{:.0} MiB",
        model.note_count,
        model.tracks.len(),
        tick_length,
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(0),
        rss_before_parse,
        rss_after_parse,
    );
    println!(
        "scenarios={} rounds={} skip_gpu={skip_gpu} gpu_resident_start={:.1} MiB",
        {
            let mut s: Vec<_> = scenarios.iter().cloned().collect();
            s.sort();
            s.join(",")
        },
        rounds,
        gpu_mb()
    );

    let Some((device, queue)) = headless_device() else {
        eprintln!("无可用 GPU 适配器，跳过");
        return;
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let colors = make_colors(model.tracks.len());
    let selection = Selection::default();
    let track_selected: HashSet<u16> = HashSet::new();
    let mut track_visible = vec![true; model.tracks.len().max(1)];
    let mut hidden_notes: HashSet<(u16, u32, u8)> = HashSet::new();
    let mut revisions = [0u64; KEY_COUNT];
    let mut revision = 0u64;

    let fit_ppu = WIDTH as f32 / tick_length as f32;
    let dense_left = dense_tick_for(&path, &model);
    let gpu_enabled = !skip_gpu;

    let mut cpu = CpuPath::new(&device, &queue, format, &colors);
    let mut gpu = if gpu_enabled {
        Some(GpuPath::new(&device, &queue, format, &colors))
    } else {
        None
    };

    let mut gpu_cold_rss_peak = rss_after_parse;
    let mut cpu_gpu_mem_delta = 0.0;
    let mut gpu_total_mem_delta = 0.0;

    // ── 1. 冷启动（全曲总览）+ 像素对照（CPU 先、GPU 后）──
    if scenarios.contains("cold") {
        let overview_view = make_view(fit_ppu, 0.0);
        let overview_uniforms = make_uniforms(&overview_view, colors.len());
        let gpu_before = gpu_mb();

        let sampler = RssPeak::start();
        let t = Instant::now();
        let cold = cpu.frame(
            &device,
            &queue,
            model.as_ref(),
            &overview_view,
            overview_uniforms,
            &track_visible,
            &track_selected,
            &hidden_notes,
            &selection,
            &revisions,
        );
        let cpu_cold_ms = elapsed_ms(t);
        let cpu_cold_rss_peak = sampler.finish();
        cpu_gpu_mem_delta = gpu_mb() - gpu_before;
        println!(
            "\n[冷启动 CPU] 总 {:.2}ms = 准备 {:.2} + 上传 {:.2} + 绘制 {:.2}；实例 {}；GPU缓冲增量 {:.2} MiB",
            cpu_cold_ms,
            cold.prepare.as_secs_f64() * 1e3,
            cold.upload.as_secs_f64() * 1e3,
            cold.draw.as_secs_f64() * 1e3,
            cold.instances,
            cpu_gpu_mem_delta
        );

        if let Some(gpu) = gpu.as_mut() {
            let gpu_before = gpu_mb();
            let sampler = RssPeak::start();
            let init = gpu.init_timed(
                &model,
                &revisions,
                &track_visible,
                &hidden_notes,
                revision,
                true,
            );
            let t = Instant::now();
            let _cold_gpu_frame = gpu.frame(
                &device,
                &queue,
                &model,
                overview_uniforms,
                revision,
                &revisions,
                &track_visible,
                &track_selected,
                &hidden_notes,
            );
            let first_draw_ms = elapsed_ms(t);
            gpu_cold_rss_peak = sampler.finish();
            let gpu_init_total_ms = init.build_notes
                + init.upload_notes
                + init.build_summaries
                + init.upload_summaries
                + first_draw_ms;
            gpu_total_mem_delta = gpu_mb() - gpu_before;
            println!(
                "[冷启动 GPU] 总 {:.2}ms = 构建音符 {:.2} + 上传音符 {:.2} + 构建摘要 {:.2} + 上传摘要 {:.2} + 首帧绘制/等待 {:.2}；音符 {}（{:.0} MiB），摘要 {}（{:.0} MiB），GPU缓冲增量 {:.0} MiB",
                gpu_init_total_ms,
                init.build_notes,
                init.upload_notes,
                init.build_summaries,
                init.upload_summaries,
                first_draw_ms,
                init.notes_count,
                init.notes_count as f64 * 12.0 / 1_048_576.0,
                init.summary_count,
                init.summary_count as f64 * 12.0 / 1_048_576.0,
                gpu_total_mem_delta,
            );
            if !init.summary_levels.is_empty() {
                let detail: Vec<String> = init
                    .summary_levels
                    .iter()
                    .enumerate()
                    .map(|(i, (block, count, ms))| {
                        format!(
                            "L{i} {block}: {count} 段/{:.2} MiB/{ms:.2}ms",
                            *count as f64 * 12.0 / 1_048_576.0
                        )
                    })
                    .collect();
                println!("[GPU 摘要档] {}", detail.join(" | "));
            }
            let cpu_img = read_rgba(&device, &queue, &cpu.target, WIDTH, HEIGHT);
            let gpu_img = read_rgba(&device, &queue, &gpu.target, WIDTH, HEIGHT);
            let (bytes, pixels) = diff_images(&cpu_img, &gpu_img);
            println!(
                "[冷启动像素] CPU vs GPU：{} 字节 / {} 像素不同（共 {} 字节）",
                bytes,
                pixels,
                cpu_img.len()
            );
        }
        println!(
            "[内存] 解析后 RSS {rss_after_parse:.0} MiB；CPU 冷启动采样峰值 {cpu_cold_rss_peak:.0} MiB；GPU 冷启动采样峰值 {gpu_cold_rss_peak:.0} MiB；当前 RSS {:.0} MiB；当前 GPU 资源 {:.1} MiB",
            current_rss_mb(),
            gpu_mb()
        );
    }

    // ── 2. 全曲总览稳态 ──
    if scenarios.contains("steady") {
        let view = make_view(fit_ppu, 0.0);
        let uniforms = make_uniforms(&view, colors.len());
        let mut cpu_prepare = Vec::new();
        let mut cpu_upload = Vec::new();
        let mut cpu_draw = Vec::new();
        let mut cpu_total = Vec::new();
        let mut gpu_upload = Vec::new();
        let mut gpu_draw = Vec::new();
        let mut gpu_total = Vec::new();
        let mut cpu_changed = 0usize;
        for round in 0..rounds {
            let pairs = if round % 2 == 0 {
                [true, false]
            } else {
                [false, true]
            };
            for is_cpu in pairs {
                if is_cpu {
                    let fm = cpu.frame(
                        &device,
                        &queue,
                        model.as_ref(),
                        &view,
                        uniforms,
                        &track_visible,
                        &track_selected,
                        &hidden_notes,
                        &selection,
                        &revisions,
                    );
                    cpu_prepare.push(fm.prepare.as_secs_f64() * 1e3);
                    cpu_upload.push(fm.upload.as_secs_f64() * 1e3);
                    cpu_draw.push(fm.draw.as_secs_f64() * 1e3);
                    cpu_total.push(fm.total().as_secs_f64() * 1e3);
                    cpu_changed += usize::from(fm.changed);
                } else if let Some(gpu) = gpu.as_mut() {
                    let fm = gpu.frame(
                        &device,
                        &queue,
                        &model,
                        uniforms,
                        revision,
                        &revisions,
                        &track_visible,
                        &track_selected,
                        &hidden_notes,
                    );
                    gpu_upload.push(fm.upload.as_secs_f64() * 1e3);
                    gpu_draw.push(fm.draw.as_secs_f64() * 1e3);
                    gpu_total.push(fm.total().as_secs_f64() * 1e3);
                }
            }
        }
        let cs = (
            stats(&cpu_prepare),
            stats(&cpu_upload),
            stats(&cpu_draw),
            stats(&cpu_total),
        );
        println!(
            "\n[全曲总览稳态 n={rounds}] CPU：准备 P50/P95/max {:.3}/{:.3}/{:.3}，上传 {:.3}/{:.3}/{:.3}，绘制 {:.3}/{:.3}/{:.3}，总计 {:.3}/{:.3}/{:.3} ms；changed {cpu_changed}",
            cs.0.0,
            cs.0.1,
            cs.0.2,
            cs.1.0,
            cs.1.1,
            cs.1.2,
            cs.2.0,
            cs.2.1,
            cs.2.2,
            cs.3.0,
            cs.3.1,
            cs.3.2
        );
        if !gpu_total.is_empty() {
            let gs = (stats(&gpu_upload), stats(&gpu_draw), stats(&gpu_total));
            println!(
                "GPU：上传状态机 {:.3}/{:.3}/{:.3}，绘制 {:.3}/{:.3}/{:.3}，总计 {:.3}/{:.3}/{:.3} ms",
                gs.0.0, gs.0.1, gs.0.2, gs.1.0, gs.1.1, gs.1.2, gs.2.0, gs.2.1, gs.2.2
            );
        }
    }

    // ── 3. 同一 LOD 档连续缩放 ──
    if scenarios.contains("zoom") {
        if select_summary_level(fit_ppu).is_none() {
            println!("\n[连续缩放] 当前 fit ppu 未进入摘要档，跳过");
        }
        if let Some(level) = select_summary_level(fit_ppu) {
            let block = SUMMARY_BLOCK_TICKS[level] as f32;
            let upper = 4.0 / block;
            let lower = if level == 0 {
                1e-5
            } else {
                4.0 / SUMMARY_BLOCK_TICKS[level - 1] as f32
            };
            let lo = (fit_ppu * 0.75).max(lower * 1.02);
            let hi = (fit_ppu * 1.35).min(upper * 0.98);
            let n = 12usize;
            let center_tick = tick_length as f32 * 0.5;
            let mut cpu_prepare = Vec::new();
            let mut cpu_upload = Vec::new();
            let mut cpu_draw = Vec::new();
            let mut cpu_total = Vec::new();
            let mut gpu_upload = Vec::new();
            let mut gpu_draw = Vec::new();
            let mut gpu_total = Vec::new();
            let mut cpu_rebuilds = 0usize;
            let mut max_pixel_diff = 0usize;
            let mut first_instances = 0usize;
            let mut last_instances = 0usize;
            let mut all_same_level = true;
            for i in 0..n {
                let t = if n <= 1 {
                    0.0
                } else {
                    i as f32 / (n - 1) as f32
                };
                let ppu = if hi > lo {
                    lo * (hi / lo).powf(t)
                } else {
                    fit_ppu
                };
                all_same_level &= select_summary_level(ppu) == Some(level);
                let scroll_x = (center_tick * ppu - WIDTH as f32 * 0.5).max(0.0);
                let view = make_view(ppu, scroll_x);
                let uniforms = make_uniforms(&view, colors.len());
                let cf = cpu.frame(
                    &device,
                    &queue,
                    model.as_ref(),
                    &view,
                    uniforms,
                    &track_visible,
                    &track_selected,
                    &hidden_notes,
                    &selection,
                    &revisions,
                );
                cpu_prepare.push(cf.prepare.as_secs_f64() * 1e3);
                cpu_upload.push(cf.upload.as_secs_f64() * 1e3);
                cpu_draw.push(cf.draw.as_secs_f64() * 1e3);
                cpu_total.push(cf.total().as_secs_f64() * 1e3);
                cpu_rebuilds += usize::from(cf.changed);
                if i == 0 {
                    first_instances = cf.instances;
                }
                last_instances = cf.instances;
                if let Some(gpu) = gpu.as_mut() {
                    let gf = gpu.frame(
                        &device,
                        &queue,
                        &model,
                        uniforms,
                        revision,
                        &revisions,
                        &track_visible,
                        &track_selected,
                        &hidden_notes,
                    );
                    gpu_upload.push(gf.upload.as_secs_f64() * 1e3);
                    gpu_draw.push(gf.draw.as_secs_f64() * 1e3);
                    gpu_total.push(gf.total().as_secs_f64() * 1e3);
                    let cpu_img = read_rgba(&device, &queue, &cpu.target, WIDTH, HEIGHT);
                    let gpu_img = read_rgba(&device, &queue, &gpu.target, WIDTH, HEIGHT);
                    let (_, pixels) = diff_images(&cpu_img, &gpu_img);
                    max_pixel_diff = max_pixel_diff.max(pixels);
                }
            }
            let cs = (
                stats(&cpu_prepare),
                stats(&cpu_upload),
                stats(&cpu_draw),
                stats(&cpu_total),
            );
            println!(
                "\n[连续缩放 同档 L{level} block={:.0} n={n} 同档={all_same_level}] CPU：准备 {:.2}/{:.2}/{:.2}，上传 {:.2}/{:.2}/{:.2}，绘制 {:.2}/{:.2}/{:.2}，总计 {:.2}/{:.2}/{:.2} ms；重建 {cpu_rebuilds}/{n}；实例 {}→{}",
                block,
                cs.0.0,
                cs.0.1,
                cs.0.2,
                cs.1.0,
                cs.1.1,
                cs.1.2,
                cs.2.0,
                cs.2.1,
                cs.2.2,
                cs.3.0,
                cs.3.1,
                cs.3.2,
                first_instances,
                last_instances
            );
            if !gpu_total.is_empty() {
                let gs = (stats(&gpu_upload), stats(&gpu_draw), stats(&gpu_total));
                println!(
                    "GPU：上传状态机 {:.2}/{:.2}/{:.2}，绘制 {:.2}/{:.2}/{:.2}，总计 {:.2}/{:.2}/{:.2} ms；最大像素差 {}",
                    gs.0.0,
                    gs.0.1,
                    gs.0.2,
                    gs.1.0,
                    gs.1.1,
                    gs.1.2,
                    gs.2.0,
                    gs.2.1,
                    gs.2.2,
                    max_pixel_diff
                );
            }
        }
    }

    // ── 4. 高速横向滚动（跨窗口跳屏）──
    if scenarios.contains("scroll") {
        let ppu = (fit_ppu * 8.0).max(1e-5);
        let visible_ticks = WIDTH as f32 / ppu;
        let max_left = (tick_length as f32 - visible_ticks).max(0.0);
        let steps = 16usize;
        let mut cpu_prepare = Vec::new();
        let mut cpu_upload = Vec::new();
        let mut cpu_draw = Vec::new();
        let mut cpu_total = Vec::new();
        let mut gpu_upload = Vec::new();
        let mut gpu_draw = Vec::new();
        let mut gpu_total = Vec::new();
        let mut cpu_rebuilds = 0usize;
        let mut max_pixel_diff = 0usize;
        let scroll_level = select_summary_level(ppu);
        let scroll_block = scroll_level.map(|i| SUMMARY_BLOCK_TICKS[i]);
        let mut prev_plan: Option<(u32, u32)> = None;
        let mut tick_overlap_sum = 0f64;
        let mut tick_window_sum = 0f64;
        let mut block_overlap_sum = 0f64;
        let mut block_window_sum = 0f64;
        let mut window_pairs = 0usize;
        for i in 0..steps {
            let left = if steps <= 1 {
                0.0
            } else {
                max_left * i as f32 / (steps - 1) as f32
            };
            let scroll_x = left * ppu;
            let view = make_view(ppu, scroll_x);
            let uniforms = make_uniforms(&view, colors.len());
            if let Some(block) = scroll_block {
                let w = plan_window(&view, WIDTH as f32, HEIGHT as f32);
                if let Some((ps, pe)) = prev_plan {
                    let overlap = pe.min(w.tick_end).saturating_sub(ps.max(w.tick_start)) as f64;
                    tick_overlap_sum += overlap;
                    tick_window_sum += (w.tick_end - w.tick_start) as f64;
                    let pb0 = ps / block;
                    let pb1 = pe.div_ceil(block);
                    let cb0 = w.tick_start / block;
                    let cb1 = w.tick_end.div_ceil(block);
                    let over = pb1.min(cb1).saturating_sub(pb0.max(cb0)) as f64;
                    block_overlap_sum += over;
                    block_window_sum += (cb1 - cb0) as f64;
                    window_pairs += 1;
                }
                prev_plan = Some((w.tick_start, w.tick_end));
            }
            let cf = cpu.frame(
                &device,
                &queue,
                model.as_ref(),
                &view,
                uniforms,
                &track_visible,
                &track_selected,
                &hidden_notes,
                &selection,
                &revisions,
            );
            cpu_prepare.push(cf.prepare.as_secs_f64() * 1e3);
            cpu_upload.push(cf.upload.as_secs_f64() * 1e3);
            cpu_draw.push(cf.draw.as_secs_f64() * 1e3);
            cpu_total.push(cf.total().as_secs_f64() * 1e3);
            cpu_rebuilds += usize::from(cf.changed);
            if let Some(gpu) = gpu.as_mut() {
                let gf = gpu.frame(
                    &device,
                    &queue,
                    &model,
                    uniforms,
                    revision,
                    &revisions,
                    &track_visible,
                    &track_selected,
                    &hidden_notes,
                );
                gpu_upload.push(gf.upload.as_secs_f64() * 1e3);
                gpu_draw.push(gf.draw.as_secs_f64() * 1e3);
                gpu_total.push(gf.total().as_secs_f64() * 1e3);
                if i == 0 || i == steps / 2 || i + 1 == steps {
                    let cpu_img = read_rgba(&device, &queue, &cpu.target, WIDTH, HEIGHT);
                    let gpu_img = read_rgba(&device, &queue, &gpu.target, WIDTH, HEIGHT);
                    let (_, pixels) = diff_images(&cpu_img, &gpu_img);
                    max_pixel_diff = max_pixel_diff.max(pixels);
                }
            }
        }
        let cs = (
            stats(&cpu_prepare),
            stats(&cpu_upload),
            stats(&cpu_draw),
            stats(&cpu_total),
        );
        println!(
            "\n[高速滚屏 n={steps} ppu={ppu:.5}] CPU：准备 {:.2}/{:.2}/{:.2}，上传 {:.2}/{:.2}/{:.2}，绘制 {:.2}/{:.2}/{:.2}，总计 {:.2}/{:.2}/{:.2} ms；重建 {cpu_rebuilds}/{steps}",
            cs.0.0,
            cs.0.1,
            cs.0.2,
            cs.1.0,
            cs.1.1,
            cs.1.2,
            cs.2.0,
            cs.2.1,
            cs.2.2,
            cs.3.0,
            cs.3.1,
            cs.3.2
        );
        if !gpu_total.is_empty() {
            let gs = (stats(&gpu_upload), stats(&gpu_draw), stats(&gpu_total));
            println!(
                "GPU：上传状态机 {:.2}/{:.2}/{:.2}，绘制 {:.2}/{:.2}/{:.2}，总计 {:.2}/{:.2}/{:.2} ms；最大像素差 {}",
                gs.0.0,
                gs.0.1,
                gs.0.2,
                gs.1.0,
                gs.1.1,
                gs.1.2,
                gs.2.0,
                gs.2.1,
                gs.2.2,
                max_pixel_diff
            );
        }
        if let Some(block) = scroll_block
            && window_pairs > 0
        {
            println!(
                "[跨窗口重叠 block={block} 对={window_pairs}] tick 重叠均值 {:.1}%，摘要块重叠均值 {:.1}%，平均每窗 {:.1} 块（重叠 {:.1}，新增 {:.1}）",
                tick_overlap_sum / tick_window_sum.max(1.0) * 100.0,
                block_overlap_sum / block_window_sum.max(1.0) * 100.0,
                block_window_sum / window_pairs as f64,
                block_overlap_sum / window_pairs as f64,
                (block_window_sum - block_overlap_sum) / window_pairs as f64
            );
        }
    }

    // ── 5. 随机跳转 ──
    if scenarios.contains("jump") {
        let ppu = (fit_ppu * 8.0).max(1e-5);
        let visible_ticks = WIDTH as f32 / ppu;
        let max_left = (tick_length as f32 - visible_ticks).max(0.0);
        let fractions = [0.83f32, 0.12, 0.67, 0.31, 0.95, 0.48, 0.05, 0.72];
        let mut cpu_prepare = Vec::new();
        let mut cpu_upload = Vec::new();
        let mut cpu_draw = Vec::new();
        let mut cpu_total = Vec::new();
        let mut gpu_upload = Vec::new();
        let mut gpu_draw = Vec::new();
        let mut gpu_total = Vec::new();
        let mut cpu_rebuilds = 0usize;
        let mut max_pixel_diff = 0usize;
        let jump_level = select_summary_level(ppu);
        let jump_block = jump_level.map(|i| SUMMARY_BLOCK_TICKS[i]);
        let mut prev_jump_plan: Option<(u32, u32)> = None;
        let mut jump_tick_overlap = 0f64;
        let mut jump_tick_total = 0f64;
        let mut jump_block_overlap = 0f64;
        let mut jump_block_total = 0f64;
        let mut jump_pairs = 0usize;
        for (idx, f) in fractions.iter().enumerate() {
            let left = max_left * f;
            let view = make_view(ppu, left * ppu);
            let uniforms = make_uniforms(&view, colors.len());
            if let Some(block) = jump_block {
                let w = plan_window(&view, WIDTH as f32, HEIGHT as f32);
                if let Some((ps, pe)) = prev_jump_plan {
                    let overlap = pe.min(w.tick_end).saturating_sub(ps.max(w.tick_start)) as f64;
                    jump_tick_overlap += overlap;
                    jump_tick_total += (w.tick_end - w.tick_start) as f64;
                    let pb0 = ps / block;
                    let pb1 = pe.div_ceil(block);
                    let cb0 = w.tick_start / block;
                    let cb1 = w.tick_end.div_ceil(block);
                    let over = pb1.min(cb1).saturating_sub(pb0.max(cb0)) as f64;
                    jump_block_overlap += over;
                    jump_block_total += (cb1 - cb0) as f64;
                    jump_pairs += 1;
                }
                prev_jump_plan = Some((w.tick_start, w.tick_end));
            }
            let cf = cpu.frame(
                &device,
                &queue,
                model.as_ref(),
                &view,
                uniforms,
                &track_visible,
                &track_selected,
                &hidden_notes,
                &selection,
                &revisions,
            );
            cpu_prepare.push(cf.prepare.as_secs_f64() * 1e3);
            cpu_upload.push(cf.upload.as_secs_f64() * 1e3);
            cpu_draw.push(cf.draw.as_secs_f64() * 1e3);
            cpu_total.push(cf.total().as_secs_f64() * 1e3);
            cpu_rebuilds += usize::from(cf.changed);
            if let Some(gpu) = gpu.as_mut() {
                let gf = gpu.frame(
                    &device,
                    &queue,
                    &model,
                    uniforms,
                    revision,
                    &revisions,
                    &track_visible,
                    &track_selected,
                    &hidden_notes,
                );
                gpu_upload.push(gf.upload.as_secs_f64() * 1e3);
                gpu_draw.push(gf.draw.as_secs_f64() * 1e3);
                gpu_total.push(gf.total().as_secs_f64() * 1e3);
                if idx == 0 || idx == fractions.len() - 1 {
                    let cpu_img = read_rgba(&device, &queue, &cpu.target, WIDTH, HEIGHT);
                    let gpu_img = read_rgba(&device, &queue, &gpu.target, WIDTH, HEIGHT);
                    let (_, pixels) = diff_images(&cpu_img, &gpu_img);
                    max_pixel_diff = max_pixel_diff.max(pixels);
                }
            }
        }
        let cs = (
            stats(&cpu_prepare),
            stats(&cpu_upload),
            stats(&cpu_draw),
            stats(&cpu_total),
        );
        println!(
            "\n[随机跳转 n={}] CPU：准备 {:.2}/{:.2}/{:.2}，上传 {:.2}/{:.2}/{:.2}，绘制 {:.2}/{:.2}/{:.2}，总计 {:.2}/{:.2}/{:.2} ms；重建 {cpu_rebuilds}/{}",
            fractions.len(),
            cs.0.0,
            cs.0.1,
            cs.0.2,
            cs.1.0,
            cs.1.1,
            cs.1.2,
            cs.2.0,
            cs.2.1,
            cs.2.2,
            cs.3.0,
            cs.3.1,
            cs.3.2,
            fractions.len()
        );
        if !gpu_total.is_empty() {
            let gs = (stats(&gpu_upload), stats(&gpu_draw), stats(&gpu_total));
            println!(
                "GPU：上传状态机 {:.2}/{:.2}/{:.2}，绘制 {:.2}/{:.2}/{:.2}，总计 {:.2}/{:.2}/{:.2} ms；最大像素差 {}",
                gs.0.0,
                gs.0.1,
                gs.0.2,
                gs.1.0,
                gs.1.1,
                gs.1.2,
                gs.2.0,
                gs.2.1,
                gs.2.2,
                max_pixel_diff
            );
        }
        if let Some(block) = jump_block
            && jump_pairs > 0
        {
            println!(
                "[随机跳转重叠 block={block} 对={jump_pairs}] tick 重叠均值 {:.1}%，摘要块重叠均值 {:.1}%",
                jump_tick_overlap / jump_tick_total.max(1.0) * 100.0,
                jump_block_overlap / jump_block_total.max(1.0) * 100.0
            );
        }
    }

    // ── 6. 播放跟随（固定缩放，每帧前进 1px，30 帧）──
    if scenarios.contains("playback") {
        let ppu = 0.15f32;
        let visible_ticks = WIDTH as f32 / ppu;
        let center_tick = dense_left + visible_ticks * 0.5;
        let start_left = (center_tick - visible_ticks * 0.5).max(0.0);
        let frames = 30usize;
        let mut cpu_prepare = Vec::new();
        let mut cpu_upload = Vec::new();
        let mut cpu_draw = Vec::new();
        let mut cpu_total = Vec::new();
        let mut gpu_upload = Vec::new();
        let mut gpu_draw = Vec::new();
        let mut gpu_total = Vec::new();
        let mut cpu_rebuilds = 0usize;
        let mut max_pixel_diff = 0usize;
        for i in 0..frames {
            let left = (start_left + i as f32).min((tick_length as f32 - visible_ticks).max(0.0));
            let view = make_view(ppu, left * ppu);
            let uniforms = make_uniforms(&view, colors.len());
            let cf = cpu.frame(
                &device,
                &queue,
                model.as_ref(),
                &view,
                uniforms,
                &track_visible,
                &track_selected,
                &hidden_notes,
                &selection,
                &revisions,
            );
            cpu_prepare.push(cf.prepare.as_secs_f64() * 1e3);
            cpu_upload.push(cf.upload.as_secs_f64() * 1e3);
            cpu_draw.push(cf.draw.as_secs_f64() * 1e3);
            cpu_total.push(cf.total().as_secs_f64() * 1e3);
            cpu_rebuilds += usize::from(cf.changed);
            if let Some(gpu) = gpu.as_mut() {
                let gf = gpu.frame(
                    &device,
                    &queue,
                    &model,
                    uniforms,
                    revision,
                    &revisions,
                    &track_visible,
                    &track_selected,
                    &hidden_notes,
                );
                gpu_upload.push(gf.upload.as_secs_f64() * 1e3);
                gpu_draw.push(gf.draw.as_secs_f64() * 1e3);
                gpu_total.push(gf.total().as_secs_f64() * 1e3);
                if i == 0 || i == frames / 2 || i + 1 == frames {
                    let cpu_img = read_rgba(&device, &queue, &cpu.target, WIDTH, HEIGHT);
                    let gpu_img = read_rgba(&device, &queue, &gpu.target, WIDTH, HEIGHT);
                    let (_, pixels) = diff_images(&cpu_img, &gpu_img);
                    max_pixel_diff = max_pixel_diff.max(pixels);
                }
            }
        }
        let cs = (
            stats(&cpu_prepare),
            stats(&cpu_upload),
            stats(&cpu_draw),
            stats(&cpu_total),
        );
        println!(
            "\n[播放跟随 {frames}帧 ppu=0.15] CPU：准备 {:.2}/{:.2}/{:.2}，上传 {:.2}/{:.2}/{:.2}，绘制 {:.2}/{:.2}/{:.2}，总计 {:.2}/{:.2}/{:.2} ms；重建 {cpu_rebuilds}/{frames}",
            cs.0.0,
            cs.0.1,
            cs.0.2,
            cs.1.0,
            cs.1.1,
            cs.1.2,
            cs.2.0,
            cs.2.1,
            cs.2.2,
            cs.3.0,
            cs.3.1,
            cs.3.2
        );
        if !gpu_total.is_empty() {
            let gs = (stats(&gpu_upload), stats(&gpu_draw), stats(&gpu_total));
            println!(
                "GPU：上传状态机 {:.2}/{:.2}/{:.2}，绘制 {:.2}/{:.2}/{:.2}，总计 {:.2}/{:.2}/{:.2} ms；最大像素差 {}",
                gs.0.0,
                gs.0.1,
                gs.0.2,
                gs.1.0,
                gs.1.1,
                gs.1.2,
                gs.2.0,
                gs.2.1,
                gs.2.2,
                max_pixel_diff
            );
        }
    }

    // ── 6b. 跨多个预取窗口的播放跟随（高速推进，覆盖窗口复用/跨窗重建）──
    if scenarios.contains("playback_cross") || scenarios.contains("playback") {
        let ppu = 0.15f32;
        let visible_ticks = WIDTH as f32 / ppu;
        let max_left = (tick_length as f32 - visible_ticks).max(0.0);
        let start_left = (tick_length as f32 * 0.25 - visible_ticks * 0.5)
            .max(0.0)
            .min(max_left);
        let frames = env_usize("YIN_RETIRE_PLAYBACK_CROSS_FRAMES", 480);
        let advance_ticks = 64.0f32;
        let mut cpu_prepare = Vec::new();
        let mut cpu_upload = Vec::new();
        let mut cpu_draw = Vec::new();
        let mut cpu_total = Vec::new();
        let mut gpu_upload = Vec::new();
        let mut gpu_draw = Vec::new();
        let mut gpu_total = Vec::new();
        let mut cpu_rebuilds = 0usize;
        let mut max_pixel_diff = 0usize;
        for i in 0..frames {
            let left = (start_left + i as f32 * advance_ticks).min(max_left);
            let view = make_view(ppu, left * ppu);
            let uniforms = make_uniforms(&view, colors.len());
            let cf = cpu.frame(
                &device,
                &queue,
                model.as_ref(),
                &view,
                uniforms,
                &track_visible,
                &track_selected,
                &hidden_notes,
                &selection,
                &revisions,
            );
            cpu_prepare.push(cf.prepare.as_secs_f64() * 1e3);
            cpu_upload.push(cf.upload.as_secs_f64() * 1e3);
            cpu_draw.push(cf.draw.as_secs_f64() * 1e3);
            cpu_total.push(cf.total().as_secs_f64() * 1e3);
            cpu_rebuilds += usize::from(cf.changed);
            if let Some(gpu) = gpu.as_mut() {
                let gf = gpu.frame(
                    &device,
                    &queue,
                    &model,
                    uniforms,
                    revision,
                    &revisions,
                    &track_visible,
                    &track_selected,
                    &hidden_notes,
                );
                gpu_upload.push(gf.upload.as_secs_f64() * 1e3);
                gpu_draw.push(gf.draw.as_secs_f64() * 1e3);
                gpu_total.push(gf.total().as_secs_f64() * 1e3);
                if i == 0 || i == frames / 2 || i + 1 == frames {
                    let cpu_img = read_rgba(&device, &queue, &cpu.target, WIDTH, HEIGHT);
                    let gpu_img = read_rgba(&device, &queue, &gpu.target, WIDTH, HEIGHT);
                    let (_, pixels) = diff_images(&cpu_img, &gpu_img);
                    max_pixel_diff = max_pixel_diff.max(pixels);
                    if pixels > 0 {
                        let mut min_x = WIDTH;
                        let mut max_x = 0u32;
                        let mut min_y = HEIGHT;
                        let mut max_y = 0u32;
                        for (idx, (a, b)) in cpu_img
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .zip(gpu_img.as_chunks::<4>().0)
                            .enumerate()
                        {
                            if a != b {
                                let x = idx as u32 % WIDTH;
                                let y = idx as u32 / WIDTH;
                                min_x = min_x.min(x);
                                max_x = max_x.max(x);
                                min_y = min_y.min(y);
                                max_y = max_y.max(y);
                            }
                        }
                        println!(
                            "[播放跟随跨窗像素] frame {i} left {left:.2} diff {pixels}px bbox x {min_x}..={max_x} y {min_y}..={max_y}"
                        );
                    }
                }
            }
        }
        let cs = (
            stats(&cpu_prepare),
            stats(&cpu_upload),
            stats(&cpu_draw),
            stats(&cpu_total),
        );
        println!(
            "\n[播放跟随跨窗 {frames}帧 ppu=0.15 每帧{advance_ticks:.0}tick 总跨度{:.0}tick] CPU：准备 {:.2}/{:.2}/{:.2}，上传 {:.2}/{:.2}/{:.2}，绘制 {:.2}/{:.2}/{:.2}，总计 {:.2}/{:.2}/{:.2} ms；重建 {cpu_rebuilds}/{frames}",
            frames as f32 * advance_ticks,
            cs.0.0,
            cs.0.1,
            cs.0.2,
            cs.1.0,
            cs.1.1,
            cs.1.2,
            cs.2.0,
            cs.2.1,
            cs.2.2,
            cs.3.0,
            cs.3.1,
            cs.3.2
        );
        if !gpu_total.is_empty() {
            let gs = (stats(&gpu_upload), stats(&gpu_draw), stats(&gpu_total));
            println!(
                "GPU：上传状态机 {:.2}/{:.2}/{:.2}，绘制 {:.2}/{:.2}/{:.2}，总计 {:.2}/{:.2}/{:.2} ms；最大像素差 {}",
                gs.0.0,
                gs.0.1,
                gs.0.2,
                gs.1.0,
                gs.1.1,
                gs.1.2,
                gs.2.0,
                gs.2.1,
                gs.2.2,
                max_pixel_diff
            );
        }
    }

    // ── 7. 密集区域原始层：进入、单键修订、隐藏拖动/取消 ──
    if scenarios.contains("edit") {
        let ppu = 1.0f32;
        let scroll_x = dense_left.max(0.0);
        let view = make_view(ppu, scroll_x);
        let uniforms = make_uniforms(&view, colors.len());
        let mut cpu_prepare = Vec::new();
        let mut cpu_upload = Vec::new();
        let mut cpu_draw = Vec::new();
        let mut cpu_total = Vec::new();
        let mut gpu_upload = Vec::new();
        let mut gpu_draw = Vec::new();
        let mut gpu_total = Vec::new();
        let mut max_pixel_diff = 0usize;

        // 进入密集窗口
        let cf = cpu.frame(
            &device,
            &queue,
            model.as_ref(),
            &view,
            uniforms,
            &track_visible,
            &track_selected,
            &hidden_notes,
            &selection,
            &revisions,
        );
        let mut dense_instances = cf.instances;
        let gf = gpu.as_mut().map(|gpu| {
            gpu.frame(
                &device,
                &queue,
                &model,
                uniforms,
                revision,
                &revisions,
                &track_visible,
                &track_selected,
                &hidden_notes,
            )
        });
        println!(
            "\n[密集窗口进入 ppu=1 tick={dense_left:.0}] CPU 总 {:.2}ms（准备 {:.2}+上传 {:.2}+绘制 {:.2}，实例 {dense_instances}）",
            cf.total().as_secs_f64() * 1e3,
            cf.prepare.as_secs_f64() * 1e3,
            cf.upload.as_secs_f64() * 1e3,
            cf.draw.as_secs_f64() * 1e3
        );
        if let Some(gf) = gf {
            println!(
                "GPU：上传状态机 {:.2}ms（不重建驻留缓冲），绘制 {:.2}ms",
                gf.upload.as_secs_f64() * 1e3,
                gf.draw.as_secs_f64() * 1e3
            );
            let cpu_img = read_rgba(&device, &queue, &cpu.target, WIDTH, HEIGHT);
            let gpu_img = read_rgba(
                &device,
                &queue,
                &gpu.as_ref().expect("gpu enabled").target,
                WIDTH,
                HEIGHT,
            );
            let (_, pixels) = diff_images(&cpu_img, &gpu_img);
            max_pixel_diff = max_pixel_diff.max(pixels);
        }

        // 5 次单键修订（模拟密集编辑的失效/增量上传成本；未改音符内容）
        let edit_key = 60u8;
        for _ in 0..5 {
            revisions[edit_key as usize] += 1;
            revision += 1;
            let cf = cpu.frame(
                &device,
                &queue,
                model.as_ref(),
                &view,
                uniforms,
                &track_visible,
                &track_selected,
                &hidden_notes,
                &selection,
                &revisions,
            );
            cpu_prepare.push(cf.prepare.as_secs_f64() * 1e3);
            cpu_upload.push(cf.upload.as_secs_f64() * 1e3);
            cpu_draw.push(cf.draw.as_secs_f64() * 1e3);
            cpu_total.push(cf.total().as_secs_f64() * 1e3);
            dense_instances = cf.instances;
            if let Some(gpu) = gpu.as_mut() {
                let gf = gpu.frame(
                    &device,
                    &queue,
                    &model,
                    uniforms,
                    revision,
                    &revisions,
                    &track_visible,
                    &track_selected,
                    &hidden_notes,
                );
                gpu_upload.push(gf.upload.as_secs_f64() * 1e3);
                gpu_draw.push(gf.draw.as_secs_f64() * 1e3);
                gpu_total.push(gf.total().as_secs_f64() * 1e3);
            }
        }
        let cs = (
            stats(&cpu_prepare),
            stats(&cpu_upload),
            stats(&cpu_draw),
            stats(&cpu_total),
        );
        println!(
            "[密集单键修订 n=5 key={edit_key} 实例 {dense_instances}] CPU：准备 {:.2}/{:.2}/{:.2}，上传 {:.2}/{:.2}/{:.2}，绘制 {:.2}/{:.2}/{:.2}，总计 {:.2}/{:.2}/{:.2} ms",
            cs.0.0,
            cs.0.1,
            cs.0.2,
            cs.1.0,
            cs.1.1,
            cs.1.2,
            cs.2.0,
            cs.2.1,
            cs.2.2,
            cs.3.0,
            cs.3.1,
            cs.3.2
        );
        if !gpu_total.is_empty() {
            let gs = (stats(&gpu_upload), stats(&gpu_draw), stats(&gpu_total));
            println!(
                "GPU：上传状态机 {:.2}/{:.2}/{:.2}，绘制 {:.2}/{:.2}/{:.2}，总计 {:.2}/{:.2}/{:.2} ms",
                gs.0.0, gs.0.1, gs.0.2, gs.1.0, gs.1.1, gs.1.2, gs.2.0, gs.2.1, gs.2.2
            );
        }

        // 拖动隐藏单音符（原位置 hidden）→ 取消
        if let Some((track, start_tick, key)) =
            find_dense_note(&model, dense_left, WIDTH as f32 / ppu)
        {
            for adding in [true, false] {
                if adding {
                    hidden_notes.insert((track, start_tick, key));
                } else {
                    hidden_notes.remove(&(track, start_tick, key));
                }
                let cf = cpu.frame(
                    &device,
                    &queue,
                    model.as_ref(),
                    &view,
                    uniforms,
                    &track_visible,
                    &track_selected,
                    &hidden_notes,
                    &selection,
                    &revisions,
                );
                let mut line = format!(
                    "[密集隐藏{} key{key} track{track}] CPU 总 {:.2}ms（准备 {:.2}+上传 {:.2}+绘制 {:.2}）",
                    if adding { "按下" } else { "取消" },
                    cf.total().as_secs_f64() * 1e3,
                    cf.prepare.as_secs_f64() * 1e3,
                    cf.upload.as_secs_f64() * 1e3,
                    cf.draw.as_secs_f64() * 1e3
                );
                if let Some(gpu) = gpu.as_mut() {
                    let gf = gpu.frame(
                        &device,
                        &queue,
                        &model,
                        uniforms,
                        revision,
                        &revisions,
                        &track_visible,
                        &track_selected,
                        &hidden_notes,
                    );
                    line.push_str(&format!(
                        "；GPU 上传 {:.2}+绘制 {:.2}={:.2}ms",
                        gf.upload.as_secs_f64() * 1e3,
                        gf.draw.as_secs_f64() * 1e3,
                        gf.total().as_secs_f64() * 1e3
                    ));
                    let cpu_img = read_rgba(&device, &queue, &cpu.target, WIDTH, HEIGHT);
                    let gpu_img = read_rgba(&device, &queue, &gpu.target, WIDTH, HEIGHT);
                    let (_, pixels) = diff_images(&cpu_img, &gpu_img);
                    max_pixel_diff = max_pixel_diff.max(pixels);
                }
                println!("{line}");
            }
        } else {
            println!("[密集隐藏] 窗口内未找到可隐藏音符，跳过");
        }
        println!("[密集编辑像素] 最大差异 {} 像素", max_pixel_diff);
    }

    // ── 8. 轨道显隐：CPU 单帧 vs GPU mask + 后台重建/分帧上传 ──
    if scenarios.contains("track") {
        let overview_view = make_view(fit_ppu, 0.0);
        let uniforms = make_uniforms(&overview_view, colors.len());
        if track_idx >= track_visible.len() {
            println!("\n[轨道显隐] track {track_idx} 不存在，跳过");
        } else {
            // 先回到全曲总览并排空 GPU 状态
            let _ = cpu.frame(
                &device,
                &queue,
                model.as_ref(),
                &overview_view,
                uniforms,
                &track_visible,
                &track_selected,
                &hidden_notes,
                &selection,
                &revisions,
            );
            let cpu_overview_img = read_rgba(&device, &queue, &cpu.target, WIDTH, HEIGHT);
            if let Some(gpu) = gpu.as_mut() {
                let _ = gpu.frame(
                    &device,
                    &queue,
                    &model,
                    uniforms,
                    revision,
                    &revisions,
                    &track_visible,
                    &track_selected,
                    &hidden_notes,
                );
                let gpu_overview_img = read_rgba(&device, &queue, &gpu.target, WIDTH, HEIGHT);
                let (_, pixels) = diff_images(&cpu_overview_img, &gpu_overview_img);
                println!("[轨道显隐基线] 全曲总览 CPU vs GPU 像素差 {pixels} 像素");
            }

            let measure_cpu_transition =
                |cpu: &mut CpuPath, track_visible: &[bool]| -> (f64, Vec<u8>) {
                    let t = Instant::now();
                    let _ = cpu.frame(
                        &device,
                        &queue,
                        model.as_ref(),
                        &overview_view,
                        uniforms,
                        track_visible,
                        &track_selected,
                        &hidden_notes,
                        &selection,
                        &revisions,
                    );
                    let ms = elapsed_ms(t);
                    let img = read_rgba(&device, &queue, &cpu.target, WIDTH, HEIGHT);
                    (ms, img)
                };

            // Hide
            track_visible[track_idx] = false;
            let (cpu_hide_ms, cpu_hide_img) = measure_cpu_transition(&mut cpu, &track_visible);
            println!("\n[轨道显隐 hide track {track_idx}] CPU {cpu_hide_ms:.2}ms");
            if let Some(gpu) = gpu.as_mut() {
                let mut frame_count = 0usize;
                let mut upload_total = 0.0;
                let mut draw_total = 0.0;
                let mut max_frame = 0.0f64;
                let mut first_frame_correct = false;
                let start = Instant::now();
                loop {
                    let frame_start = Instant::now();
                    let gf = gpu.frame(
                        &device,
                        &queue,
                        &model,
                        uniforms,
                        revision,
                        &revisions,
                        &track_visible,
                        &track_selected,
                        &hidden_notes,
                    );
                    let frame_ms = frame_start.elapsed().as_secs_f64() * 1e3;
                    upload_total += gf.upload.as_secs_f64() * 1e3;
                    draw_total += gf.draw.as_secs_f64() * 1e3;
                    max_frame = max_frame.max(frame_ms);
                    if frame_count == 0 {
                        let img = read_rgba(&device, &queue, &gpu.target, WIDTH, HEIGHT);
                        let (_, pixels) = diff_images(&img, &cpu_hide_img);
                        first_frame_correct = pixels == 0;
                        println!(
                            "GPU hide 首帧 {:.2}ms，与 CPU 像素 diff {} 像素（{}）",
                            frame_ms,
                            pixels,
                            if first_frame_correct {
                                "正确"
                            } else {
                                "不一致"
                            }
                        );
                    }
                    frame_count += 1;
                    if gpu.is_settled(revision, &revisions, &track_visible, &hidden_notes) {
                        break;
                    }
                    let sleep = FRAME_MS - frame_ms;
                    if sleep > 0.0 {
                        std::thread::sleep(Duration::from_secs_f64(sleep / 1e3));
                    }
                    if frame_count >= 2000 {
                        println!("GPU hide 等待超时");
                        break;
                    }
                }
                let settle_ms = elapsed_ms(start);
                let final_img = read_rgba(&device, &queue, &gpu.target, WIDTH, HEIGHT);
                let (_, final_diff) = diff_images(&final_img, &cpu_hide_img);
                println!(
                    "GPU hide 完成: frames {frame_count}, wall {settle_ms:.1}ms, upload累计 {upload_total:.1}ms, draw累计 {draw_total:.1}ms, 最大帧 {max_frame:.1}ms；首帧正确 {first_frame_correct}，最终像素差 {final_diff} 像素",
                );
            }

            // Restore
            track_visible[track_idx] = true;
            let (cpu_restore_ms, cpu_restore_img) =
                measure_cpu_transition(&mut cpu, &track_visible);
            println!("[轨道显隐 restore track {track_idx}] CPU {cpu_restore_ms:.2}ms");
            if let Some(gpu) = gpu.as_mut() {
                let mut frame_count = 0usize;
                let mut upload_total = 0.0;
                let mut draw_total = 0.0;
                let mut max_frame = 0.0f64;
                let mut first_diff = usize::MAX;
                let mut first_correct_frame: Option<usize> = None;
                let mut first_correct_ms: Option<f64> = None;
                let start = Instant::now();
                loop {
                    let frame_start = Instant::now();
                    let gf = gpu.frame(
                        &device,
                        &queue,
                        &model,
                        uniforms,
                        revision,
                        &revisions,
                        &track_visible,
                        &track_selected,
                        &hidden_notes,
                    );
                    let frame_ms = frame_start.elapsed().as_secs_f64() * 1e3;
                    upload_total += gf.upload.as_secs_f64() * 1e3;
                    draw_total += gf.draw.as_secs_f64() * 1e3;
                    max_frame = max_frame.max(frame_ms);
                    if frame_count == 0 {
                        let img = read_rgba(&device, &queue, &gpu.target, WIDTH, HEIGHT);
                        let (_, pixels) = diff_images(&img, &cpu_restore_img);
                        first_diff = pixels;
                        if pixels == 0 {
                            first_correct_frame = Some(0);
                            first_correct_ms = Some(elapsed_ms(start));
                        }
                        println!(
                            "GPU restore 首帧 {:.2}ms，与 CPU 像素 diff {} 像素",
                            frame_ms, pixels
                        );
                    }
                    // 在分帧上传阶段抽样像素，定位首帧正确时间（读回不计入帧耗时）
                    if gpu.rebuild_uploading() {
                        let img = read_rgba(&device, &queue, &gpu.target, WIDTH, HEIGHT);
                        let (_, pixels) = diff_images(&img, &cpu_restore_img);
                        if pixels == 0 && first_correct_frame.is_none() {
                            first_correct_frame = Some(frame_count);
                            first_correct_ms = Some(elapsed_ms(start));
                        }
                    }
                    frame_count += 1;
                    if gpu.is_settled(revision, &revisions, &track_visible, &hidden_notes) {
                        break;
                    }
                    let sleep = FRAME_MS - frame_ms;
                    if sleep > 0.0 {
                        std::thread::sleep(Duration::from_secs_f64(sleep / 1e3));
                    }
                    if frame_count >= 2000 {
                        println!("GPU restore 等待超时");
                        break;
                    }
                }
                let settle_ms = elapsed_ms(start);
                let final_img = read_rgba(&device, &queue, &gpu.target, WIDTH, HEIGHT);
                let (_, final_diff) = diff_images(&final_img, &cpu_restore_img);
                if final_diff == 0 && first_correct_frame.is_none() {
                    first_correct_frame = Some(frame_count.saturating_sub(1));
                    first_correct_ms = Some(settle_ms);
                }
                println!(
                    "GPU restore 完成: frames {frame_count}, wall {settle_ms:.1}ms, upload累计 {upload_total:.1}ms, draw累计 {draw_total:.1}ms, 最大帧 {max_frame:.1}ms；首帧差 {first_diff} 像素，首个全等帧 {:?}（约 {:?}ms），最终像素差 {final_diff} 像素",
                    first_correct_frame, first_correct_ms,
                );
            }
        }
    }

    println!(
        "\n== {label} 汇总 == parse {parse_ms:.1}ms, RSS {rss_after_parse:.0}→{:.0} MiB, GPU 资源 {:.1} MiB (冷启动后±{:.1}/{:.1})",
        current_rss_mb(),
        gpu_mb(),
        cpu_gpu_mem_delta,
        gpu_total_mem_delta
    );
}
