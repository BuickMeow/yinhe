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
    /// 该任务要绘制到的 RenderContext 目标代次。
    pub target_generation: u64,
    /// 所属文档身份，切页后旧文档任务不得被误判为当前内容已渲染。
    pub doc_id: u64,
}

impl RenderJob {
    /// 本任务对同一目标代次是否产生相同画面的内容指纹（只用于任务去重/完成
    /// 状态判断，不参与正确性）。普通缓存层用 cache_key 表达内容身份，避免
    /// 仅带 uniform 的后续帧因空 instances 被误判成新内容。
    pub fn fingerprint(&self) -> u64 {
        fn hash_bytes(mut h: u64, bytes: &[u8]) -> u64 {
            for &b in bytes {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
            h
        }
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        h = hash_bytes(h, bytemuck::bytes_of(&self.uniforms));
        h = hash_bytes(h, &(self.track_colors.len() as u64).to_le_bytes());
        for c in &self.track_colors {
            for v in c {
                h = hash_bytes(h, &v.to_bits().to_le_bytes());
            }
        }
        h = hash_bytes(h, bytemuck::bytes_of(&self.selection));
        h = hash_bytes(h, &(self.exclude_table.len() as u64).to_le_bytes());
        for pair in &self.exclude_table {
            for v in pair {
                h = hash_bytes(h, &v.to_le_bytes());
            }
        }
        h = hash_bytes(h, &(self.note_layers.len() as u64).to_le_bytes());
        for nl in &self.note_layers {
            h = hash_bytes(h, &nl.cache_key.to_le_bytes());
            h = hash_bytes(h, &[u8::from(nl.force)]);
            if nl.force || nl.cache_key == 0 {
                h = hash_bytes(h, &(nl.instances.len() as u64).to_le_bytes());
                for inst in &nl.instances {
                    h = hash_bytes(h, bytemuck::bytes_of(inst));
                }
            }
        }
        let atlas = self
            .note_label_atlas
            .as_ref()
            .map(|a| Arc::as_ptr(a) as usize as u64)
            .unwrap_or(0);
        h = hash_bytes(h, &atlas.to_le_bytes());
        hash_bytes(h, &self.doc_id.to_le_bytes())
    }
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

type ThreadWake = Arc<dyn Fn() + Send + Sync>;

/// Shared state between the render thread and the UI thread.
///
/// The render thread renders into `target_view`; the UI thread
/// displays it via `RenderContext::paint_texture_only()`.
struct SharedState {
    target_view: wgpu::TextureView,
    width: u32,
    height: u32,
    target_generation: u64,
    rendered_generation: u64,
    completed_content_key: Option<u64>,
    wake: Option<ThreadWake>,
}

/// Handle to the render thread from the UI side.
pub struct RenderThreadHandle {
    job_tx: std::sync::mpsc::Sender<RenderJob>,
    running: Arc<AtomicBool>,
    shared: Arc<Mutex<SharedState>>,
    last_sent: Mutex<Option<(u64, u64)>>,
    #[cfg(feature = "test-support")]
    test_pause: Arc<TestPause>,
}

#[cfg(feature = "test-support")]
#[derive(Default)]
struct TestPause {
    paused: Mutex<bool>,
    cv: std::sync::Condvar,
}

#[cfg(feature = "test-support")]
impl TestPause {
    fn wait_while_paused(&self) {
        let mut paused = match self.paused.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        while *paused {
            paused = match self.cv.wait(paused) {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
        }
    }

    fn set(&self, paused: bool) {
        let mut state = match self.paused.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        *state = paused;
        if !paused {
            self.cv.notify_all();
        }
    }
}

impl RenderThreadHandle {
    /// Spawn the render thread.
    ///
    /// `device`/`queue` are cloned from the shared `RenderState`.
    /// `initial_view` is the offscreen texture view from `RenderContext`
    /// that the render thread will draw into.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        device: wgpu::Device,
        queue: wgpu::Queue,
        format: wgpu::TextureFormat,
        initial_view: wgpu::TextureView,
        initial_width: u32,
        initial_height: u32,
        wake: Option<crate::automation::AutomationCurveWake>,
    ) -> Self {
        let (job_tx, job_rx) = std::sync::mpsc::channel::<RenderJob>();

        let running = Arc::new(AtomicBool::new(true));
        let wake: Option<ThreadWake> = wake.map(Arc::from);

        let shared = Arc::new(Mutex::new(SharedState {
            target_view: initial_view,
            width: initial_width,
            height: initial_height,
            target_generation: 0,
            rendered_generation: 0,
            completed_content_key: None,
            wake,
        }));

        let running_clone = Arc::clone(&running);
        let shared_clone = Arc::clone(&shared);
        #[cfg(feature = "test-support")]
        let test_pause = Arc::new(TestPause::default());
        #[cfg(feature = "test-support")]
        let test_pause_thread = Arc::clone(&test_pause);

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
                    #[cfg(feature = "test-support")]
                    test_pause_thread.wait_while_paused();
                    if !running_clone.load(Ordering::Relaxed) {
                        break;
                    }
                    while let Ok(mut newer) = job_rx.try_recv() {
                        if newer.target_generation == job.target_generation {
                            for (layer, pending) in
                                newer.note_layers.iter_mut().zip(job.note_layers)
                            {
                                layer.inherit_pending(pending);
                            }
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

                    let job_generation = job.target_generation;
                    let job_content_key = job.fingerprint();
                    let state = shared_clone.lock().unwrap();
                    if state.target_generation != job_generation {
                        drop(state);
                        continue;
                    }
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
                    {
                        // 提交前再核对目标代次：并发缩放产生的旧任务不得写进新目标/交接预览。
                        let state = match shared_clone.lock() {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                        if state.target_generation != job_generation {
                            continue;
                        }
                    }
                    queue.submit(std::iter::once(encoder.finish()));
                    let shared_done = Arc::clone(&shared_clone);
                    queue.on_submitted_work_done(move || {
                        let wake = {
                            let mut state = match shared_done.lock() {
                                Ok(g) => g,
                                Err(p) => p.into_inner(),
                            };
                            if state.target_generation != job_generation {
                                return;
                            }
                            state.rendered_generation = job_generation;
                            state.completed_content_key = Some(job_content_key);
                            state.wake.clone()
                        };
                        if let Some(wake) = wake {
                            wake();
                        }
                    });
                    renderer.notify_submitted();
                    let _ = device.poll(wgpu::PollType::Poll);
                }
                tracing::info!("Render thread stopped");
            })
            .expect("failed to spawn render thread");

        Self {
            job_tx,
            running,
            shared,
            last_sent: Mutex::new(None),
            #[cfg(feature = "test-support")]
            test_pause,
        }
    }

    /// Send a render job to the render thread, skipping byte-identical repeats so
    /// completion wakeups cannot loop on an idle UI.
    pub fn send_job(&self, job: RenderJob) {
        let key = (job.target_generation, job.fingerprint());
        let mut last = match self.last_sent.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if *last == Some(key) {
            return;
        }
        *last = Some(key);
        drop(last);
        let _ = self.job_tx.send(job);
    }

    /// Update the target texture view (called by `RenderContext` on resize).
    pub fn update_target(&self, view: wgpu::TextureView, width: u32, height: u32, generation: u64) {
        let mut state = match self.shared.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if state.target_generation == generation {
            return;
        }
        state.target_view = view;
        state.width = width;
        state.height = height;
        state.target_generation = generation;
    }

    /// 当前目标代次是否已经提交过画面（用于尺寸交接确认）。
    pub fn is_target_rendered(&self, generation: u64) -> bool {
        let state = match self.shared.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        state.target_generation == generation && state.rendered_generation == generation
    }

    /// 当前目标代次且内容指纹对应的任务是否已完成并可展示。
    pub fn is_content_rendered(&self, generation: u64, content_key: u64) -> bool {
        let state = match self.shared.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        state.target_generation == generation
            && state.rendered_generation == generation
            && state.completed_content_key == Some(content_key)
    }

    #[cfg(feature = "test-support")]
    pub fn set_test_paused(&self, paused: bool) {
        self.test_pause.set(paused);
    }

    /// Shut down the render thread.
    pub fn shutdown(&self) {
        self.running.store(false, Ordering::Release);
        #[cfg(feature = "test-support")]
        self.test_pause.set(false);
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
