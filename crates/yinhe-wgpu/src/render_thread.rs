//! Independent render thread for GPU rendering, decoupled from the UI thread.
//!
//! The render thread owns an `InstanceRenderer` and renders into the
//! offscreen texture managed by `RenderContext`. The UI thread sends
//! `RenderJob`s via a channel; the render thread uploads, draws, and
//! submits GPU commands asynchronously. The UI thread then displays
//! the texture via `RenderContext::paint_texture_only()`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::renderer::InstanceRenderer;
use crate::vertex::Uniforms;

/// A render job sent from the UI thread to the render thread.
///
/// Contains pre-built instance data and uniforms so the render thread
/// only needs to do GPU upload + draw + submit — no CPU-heavy work.
pub struct RenderJob {
    pub width: u32,
    pub height: u32,
    pub uniforms: Uniforms,
    /// Track colors as `Vec<[f32; 4]>` (RGBA per track).
    pub track_colors: Vec<[f32; 4]>,
    pub selection: crate::vertex::SelectionUniform,
    /// 选中高亮排除表（空 = 禁用；mask 由 uniforms.exclude_mask 传入）。
    pub exclude_table: Vec<[u32; 2]>,
    pub note_layers: Vec<NoteLayerData>,
    /// 音名标签图集（仅在原始层显示标签时携带；渲染线程按 Arc 指针对比去重）。
    pub note_label_atlas: Option<Arc<crate::NoteLabelAtlas>>,
}

/// Pre-built note layer data (12B NoteInstance).
pub struct NoteLayerData {
    pub instances: Vec<crate::vertex::NoteInstance>,
    pub cache_key: u64,
    /// If true, always upload (ignore cache).
    pub force: bool,
}

impl NoteLayerData {
    /// UI 只在窗口变化的第一帧发送实例。合帧时保留尚未上传的同键数据，
    /// 否则最新帧只带 uniform，会把新窗口误上传为空层。
    fn inherit_pending(&mut self, previous: Self) {
        if !self.force
            && !previous.force
            && self.cache_key != 0
            && self.cache_key == previous.cache_key
            && self.instances.is_empty()
        {
            self.instances = previous.instances;
        }
    }
}

/// Shared state between the render thread and the UI thread.
///
/// The render thread renders into `target_view`; the UI thread
/// displays it via `RenderContext::paint_texture_only()`.
struct SharedState {
    target_view: wgpu::TextureView,
    width: u32,
    height: u32,
}

/// Handle to the render thread from the UI side.
pub struct RenderThreadHandle {
    job_tx: std::sync::mpsc::Sender<RenderJob>,
    running: Arc<AtomicBool>,
    shared: Arc<Mutex<SharedState>>,
}

impl RenderThreadHandle {
    /// Spawn the render thread.
    ///
    /// `device`/`queue` are cloned from the shared `RenderState`.
    /// `initial_view` is the offscreen texture view from `RenderContext`
    /// that the render thread will draw into.
    pub fn spawn(
        device: wgpu::Device,
        queue: wgpu::Queue,
        format: wgpu::TextureFormat,
        initial_view: wgpu::TextureView,
        initial_width: u32,
        initial_height: u32,
    ) -> Self {
        let (job_tx, job_rx) = std::sync::mpsc::channel::<RenderJob>();

        let running = Arc::new(AtomicBool::new(true));

        let shared = Arc::new(Mutex::new(SharedState {
            target_view: initial_view,
            width: initial_width,
            height: initial_height,
        }));

        let running_clone = Arc::clone(&running);
        let shared_clone = Arc::clone(&shared);

        let mut renderer = InstanceRenderer::new(device.clone(), queue.clone(), format);

        std::thread::Builder::new()
            .name("yinhe-render".into())
            .stack_size(32 * 1024 * 1024) // 32 MB - 大缓冲区/深度调用栈的安全余量
            .spawn(move || {
                tracing::info!("Render thread started");
                let mut uploaded_label_atlas: Option<Arc<crate::NoteLabelAtlas>> = None;
                loop {
                    if !running_clone.load(Ordering::Relaxed) {
                        break;
                    }

                    let Ok(mut job) = job_rx.recv() else { break };
                    while let Ok(mut newer) = job_rx.try_recv() {
                        for (layer, pending) in newer.note_layers.iter_mut().zip(job.note_layers) {
                            layer.inherit_pending(pending);
                        }
                        if newer.note_label_atlas.is_none() {
                            newer.note_label_atlas = job.note_label_atlas.take();
                        }
                        job = newer;
                    }
                    if let Some(atlas) = job.note_label_atlas.as_ref()
                        && !uploaded_label_atlas
                            .as_ref()
                            .is_some_and(|prev| Arc::ptr_eq(prev, atlas))
                        && renderer.upload_note_label_atlas(atlas)
                    {
                        uploaded_label_atlas = Some(Arc::clone(atlas));
                    }

                    let state = shared_clone.lock().unwrap();
                    let target_view = state.target_view.clone();
                    let width = state.width;
                    let height = state.height;
                    drop(state); // Release lock before GPU work

                    // Upload uniforms
                    renderer.upload_uniforms(job.uniforms);
                    renderer.upload_track_colors(&job.track_colors);
                    renderer.upload_selection(&job.selection);
                    renderer.upload_selection_exclude(&job.exclude_table);

                    // Ensure enough layers
                    let total_layers = job.note_layers.len();
                    renderer.ensure_layers(total_layers);

                    // Upload note layers (cache_key=0 means force)
                    for (layer_idx, nl) in job.note_layers.into_iter().enumerate() {
                        let cache_key = nl.cache_key;
                        renderer.upload_owned_notes(
                            layer_idx,
                            if nl.force { 0 } else { cache_key },
                            nl.instances,
                        );
                    }

                    // Draw + submit
                    let mut encoder =
                        device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("render_thread_frame"),
                        });
                    renderer.draw(&mut encoder, &target_view, width, height);
                    queue.submit(std::iter::once(encoder.finish()));
                    renderer.notify_submitted();
                }
                tracing::info!("Render thread stopped");
            })
            .expect("failed to spawn render thread");

        Self {
            job_tx,
            running,
            shared,
        }
    }

    /// Send a render job to the render thread.
    pub fn send_job(&self, job: RenderJob) {
        let _ = self.job_tx.send(job);
    }

    /// Update the target texture view (called by `RenderContext` on resize).
    pub fn update_target(&self, view: wgpu::TextureView, width: u32, height: u32) {
        let mut state = self.shared.lock().unwrap();
        state.target_view = view;
        state.width = width;
        state.height = height;
    }

    /// Shut down the render thread.
    pub fn shutdown(&self) {
        self.running.store(false, Ordering::Release);
    }
}

impl Drop for RenderThreadHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[test]
fn coalescing_preserves_pending_upload_only_for_same_cached_layer() {
    let layer = |key, force| NoteLayerData {
        cache_key: key,
        force,
        instances: vec![],
    };
    let full = |key| NoteLayerData {
        instances: vec![crate::vertex::NoteInstance {
            start_tick: 1,
            end_tick: 8,
            packed: 0,
        }],
        ..layer(key, false)
    };
    let mut same = layer(2, false);
    same.inherit_pending(full(2));
    assert_eq!(same.instances.len(), 1);
    let mut newest = full(2);
    newest.instances[0].start_tick = 3;
    newest.inherit_pending(same);
    assert_eq!(newest.instances[0].start_tick, 3);
    for (mut next, old) in [
        (layer(3, false), full(2)),
        (layer(2, true), full(2)),
        (layer(0, false), full(0)),
    ] {
        next.inherit_pending(old);
        assert!(next.instances.is_empty());
    }
}
