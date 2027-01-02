//! Independent render thread for GPU rendering, decoupled from the UI thread.
//!
//! The render thread owns an `InstanceRenderer` and renders into the
//! offscreen texture managed by `RenderContext`. The UI thread sends
//! `RenderJob`s via a channel; the render thread uploads, draws, and
//! submits GPU commands asynchronously. The UI thread then displays
//! the texture through the shared presentation plan.

#[cfg(feature = "test-support")]
use std::sync::Condvar;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(feature = "test-support")]
use std::time::{Duration, Instant};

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
    /// 内容数据/样式指纹与烘焙时的隐藏源状态（供呈现事实绑定实际纹理）。
    pub data_sig: u64,
    pub style_sig: u64,
    pub hidden_hash: u64,
    pub hidden_empty: bool,
    pub hidden_keys: [u64; 4],
    /// 本任务实际绘制的物理视口尺寸（可小于纹理容量）。
    pub viewport: (u32, u32),
    /// 目标纹理有效 UV 上限（设备裁剪/%容量子区时 <1）。
    pub uv_max: (f32, f32),
    /// 生成该层时实际使用的 LOD 摘要块（None = Raw），用于局部补画核验层型。
    pub lod_block: Option<u32>,
    /// 发送时绑定的目标视图 epoch，由 `send_job` 填写。
    pub target_epoch: u64,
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
        h = hash_bytes(h, &self.data_sig.to_le_bytes());
        h = hash_bytes(h, &self.style_sig.to_le_bytes());
        h = hash_bytes(h, &self.hidden_hash.to_le_bytes());
        h = hash_bytes(h, &[u8::from(self.hidden_empty)]);
        for word in self.hidden_keys {
            h = hash_bytes(h, &word.to_le_bytes());
        }
        h = hash_bytes(h, &self.viewport.0.to_le_bytes());
        h = hash_bytes(h, &self.viewport.1.to_le_bytes());
        h = hash_bytes(h, &self.uv_max.0.to_bits().to_le_bytes());
        h = hash_bytes(h, &self.uv_max.1.to_bits().to_le_bytes());
        h = hash_bytes(h, &self.lod_block.unwrap_or(u32::MAX).to_le_bytes());
        hash_bytes(h, &self.doc_id.to_le_bytes())
    }
}

/// Pre-built note layer data (12B NoteInstance).
pub struct NoteLayerData {
    pub instances: Vec<crate::vertex::NoteInstance>,
    pub cache_key: u64,
    /// If true, always upload (ignore cache).
    pub force: bool,
    /// `true` 表示 `instances` 是该 cache_key 的完整载荷（即使为空也是真实
    /// 空窗口）；`false` 表示 UI 依据共享层键省略了载荷，渲染线程仅在自身
    /// 实际持有同键时才可跳过上传，否则必须丢弃并请求 UI 恢复载荷。
    pub payload_attached: bool,
}

impl NoteLayerData {
    /// UI 只在窗口变化的第一帧发送实例。合帧时保留尚未上传的同键数据，
    /// 否则最新帧只带 uniform，会把新窗口误上传为空层。
    fn inherit_pending(&mut self, previous: Self) {
        if !self.force
            && !previous.force
            && self.cache_key != 0
            && self.cache_key == previous.cache_key
            && !self.payload_attached
        {
            self.instances = previous.instances;
            self.payload_attached = previous.payload_attached;
        }
    }
}

/// 最近一次成功入队的目标纹理内容事实。
#[derive(Clone, Copy)]
pub struct SubmittedFrameMeta {
    pub generation: u64,
    pub doc_id: u64,
    pub target_epoch: u64,
    pub content_key: u64,
    pub data_sig: u64,
    pub style_sig: u64,
    pub hidden_hash: u64,
    pub hidden_empty: bool,
    pub hidden_keys: [u64; 4],
    pub viewport: (u32, u32),
    pub uv_max: (f32, f32),
    pub uniforms: Uniforms,
    /// 发布该提交时绑定的暂存目标纹理 token（与 epoch 共同唯一标识写入目标）。
    pub target_token: u64,
    pub lod_block: Option<u32>,
}

type ThreadWake = Arc<dyn Fn() + Send + Sync>;

/// Shared state between the render thread and the UI thread.
///
/// The render thread renders into `target_view`; the UI thread
/// displays it through the shared presentation plan.
struct SharedState {
    target_view: wgpu::TextureView,
    width: u32,
    height: u32,
    capacity_width: u32,
    capacity_height: u32,
    target_generation: u64,
    target_doc_id: u64,
    /// 每次目标视图/文档/代次实际变化递增；旧 epoch 的提交必须丢弃。
    target_epoch: u64,
    target_token: u64,
    submitted_meta: Option<SubmittedFrameMeta>,
    /// 渲染线程实际拥有的音符层上传键（按层索引），用于判断任务丢弃后是否需要恢复载荷。
    note_layer_keys: Vec<Option<u64>>,
    /// 最近一次对当前目标代次/文档成功 `queue.submit` 的画面事实：
    /// 同队列顺序保证随后 egui 采样看到这帧合法画面，不等待 GPU 完成回调。
    submitted_generation: u64,
    submitted_doc_id: u64,
    wake: Option<ThreadWake>,
    #[cfg(feature = "test-support")]
    submitted_jobs: u64,
}

/// Handle to the render thread from the UI side.
pub struct RenderThreadHandle {
    job_tx: std::sync::mpsc::Sender<RenderJob>,
    running: Arc<AtomicBool>,
    shared: Arc<Mutex<SharedState>>,
    /// 串行化“确认目标仍匹配 + queue.submit”与 `update_target`：
    /// 避免最后检查后目标已切换仍把旧任务写入复用中的新目标。
    target_lock: Arc<Mutex<()>>,
    last_sent: Arc<Mutex<Option<(u64, u64)>>>,
    #[cfg(feature = "test-support")]
    test_pause: Arc<TestPause>,
    #[cfg(feature = "test-support")]
    test_sent_jobs: Arc<std::sync::atomic::AtomicU64>,
    #[cfg(feature = "test-support")]
    test_before_seal_hook: Arc<Mutex<TestHandleHookSlot>>,
    #[cfg(feature = "test-support")]
    test_after_seal_hook: Arc<Mutex<TestHandleHookSlot>>,
}

#[cfg(feature = "test-support")]
type TestHandleHook = Box<dyn Fn(&RenderThreadHandle) + Send + Sync>;
#[cfg(feature = "test-support")]
type TestHandleHookSlot = Option<TestHandleHook>;

#[cfg(feature = "test-support")]
#[derive(Default)]
struct TestPause {
    paused: Mutex<bool>,
    after_submit: Mutex<bool>,
    before_commit: Mutex<bool>,
    waiting_before_job: std::sync::atomic::AtomicBool,
    cv: std::sync::Condvar,
    before_commit_cv: std::sync::Condvar,
    signals: Mutex<TestSignals>,
    signal_cv: Condvar,
}

#[cfg(feature = "test-support")]
#[derive(Default)]
struct TestSignals {
    waiting_before_commit: bool,
    submitted_jobs: u64,
    commit_completed: u64,
    commit_rejections: u64,
}

#[cfg(feature = "test-support")]
impl TestPause {
    fn wait_while(mutex: &Mutex<bool>, cv: &std::sync::Condvar) {
        let mut paused = match mutex.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        while *paused {
            paused = match cv.wait(paused) {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
        }
    }

    fn set_flag(mutex: &Mutex<bool>, cv: &std::sync::Condvar, paused: bool) {
        let mut state = match mutex.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        *state = paused;
        if !paused {
            cv.notify_all();
        }
    }

    fn wait_while_paused(&self) {
        self.waiting_before_job.store(true, Ordering::Release);
        Self::wait_while(&self.paused, &self.cv);
        self.waiting_before_job.store(false, Ordering::Release);
    }

    fn wait_while_paused_after_submit(&self) {
        Self::wait_while(&self.after_submit, &self.cv);
    }

    fn wait_while_paused_before_commit(&self) {
        self.update_signal(|s| s.waiting_before_commit = true);
        Self::wait_while(&self.before_commit, &self.before_commit_cv);
        self.update_signal(|s| s.waiting_before_commit = false);
    }

    fn set(&self, paused: bool) {
        Self::set_flag(&self.paused, &self.cv, paused);
    }

    fn set_after_submit(&self, paused: bool) {
        Self::set_flag(&self.after_submit, &self.cv, paused);
    }

    fn set_before_commit(&self, paused: bool) {
        Self::set_flag(&self.before_commit, &self.before_commit_cv, paused);
    }

    fn update_signal(&self, f: impl FnOnce(&mut TestSignals)) {
        let mut state = match self.signals.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        f(&mut state);
        self.signal_cv.notify_all();
    }

    fn signal_snapshot(&self) -> (bool, u64, u64, u64) {
        let state = match self.signals.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        (
            state.waiting_before_commit,
            state.submitted_jobs,
            state.commit_completed,
            state.commit_rejections,
        )
    }

    fn wait_signal(&self, what: &str, mut done: impl FnMut(&TestSignals) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut state = match self.signals.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        while !done(&state) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                panic!("等待测试信号超时: {what}");
            }
            let (next, timeout) = match self.signal_cv.wait_timeout(state, left) {
                Ok(v) => v,
                Err(p) => p.into_inner(),
            };
            state = next;
            if timeout.timed_out() && !done(&state) {
                panic!("等待测试信号超时: {what}");
            }
        }
        true
    }

    fn wait_submitted_jobs_at_least(&self, target: u64) {
        self.wait_signal("submitted_jobs", |s| s.submitted_jobs >= target);
    }

    fn wait_commit_completed_at_least(&self, target: u64) {
        self.wait_signal("commit_completed", |s| s.commit_completed >= target);
    }

    fn wait_before_commit_waiting(&self) {
        self.wait_signal("before_commit_waiting", |s| s.waiting_before_commit);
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
            capacity_width: initial_width,
            capacity_height: initial_height,
            target_generation: 0,
            target_doc_id: 0,
            target_epoch: 0,
            target_token: 0,
            submitted_meta: None,
            note_layer_keys: Vec::new(),
            submitted_generation: 0,
            submitted_doc_id: 0,
            wake,
            #[cfg(feature = "test-support")]
            submitted_jobs: 0,
        }));
        let target_lock = Arc::new(Mutex::new(()));
        let last_sent = Arc::new(Mutex::new(None));

        let running_clone = Arc::clone(&running);
        let shared_clone = Arc::clone(&shared);
        let target_lock_thread = Arc::clone(&target_lock);
        let last_sent_thread = Arc::clone(&last_sent);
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
                    let job_doc_id = job.doc_id;
                    let job_content_key = job.fingerprint();
                    let state = match shared_clone.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    if state.target_generation != job_generation
                        || state.target_doc_id != job_doc_id
                        || state.target_epoch != job.target_epoch
                    {
                        drop(state);
                        continue;
                    }
                    let target_view = state.target_view.clone();
                    let cap_w = state.capacity_width;
                    let cap_h = state.capacity_height;
                    drop(state); // Release lock before GPU work

                    // Upload uniforms
                    renderer.upload_uniforms(job.uniforms);
                    renderer.upload_track_colors(&job.track_colors);
                    renderer.upload_selection(&job.selection);
                    renderer.upload_selection_exclude(&job.exclude_table);

                    // Ensure enough layers
                    let total_layers = job.note_layers.len();
                    let missing_payload = job.note_layers.iter().enumerate().any(|(index, nl)| {
                        !nl.force
                            && nl.cache_key != 0
                            && !nl.payload_attached
                            && renderer.note_layer_cache_key(index) != Some(nl.cache_key)
                    });
                    if missing_payload {
                        // UI 省略载荷时依据的层键已过期（曾被拒任务或合帧改写）：
                        // 不得用空数组覆盖层，清空共享层键与去重键并唤醒 UI 重发。
                        let wake = {
                            let mut state = match shared_clone.lock() {
                                Ok(g) => g,
                                Err(p) => p.into_inner(),
                            };
                            state.note_layer_keys.clear();
                            state.wake.clone()
                        };
                        if let Ok(mut last) = last_sent_thread.lock() {
                            *last = None;
                        }
                        if let Some(wake) = wake {
                            wake();
                        }
                        continue;
                    }
                    renderer.ensure_layers(total_layers);

                    // 即将改写渲染器音符层：先把共享层键标成未知，防止 UI 在
                    // 上传途中按旧键省略载荷；随后无论最终提交与否都记录渲染器
                    // 的真实层键，避免被拒任务的层内容与提交事实混淆。
                    {
                        let mut state = match shared_clone.lock() {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                        if state.note_layer_keys.len() < total_layers {
                            state.note_layer_keys.resize(total_layers, None);
                        }
                        for slot in state.note_layer_keys.iter_mut().take(total_layers) {
                            *slot = None;
                        }
                    }
                    // Upload note layers (cache_key=0 means force)
                    for (layer_idx, nl) in job.note_layers.into_iter().enumerate() {
                        let cache_key = nl.cache_key;
                        renderer.upload_owned_notes(
                            layer_idx,
                            if nl.force { 0 } else { cache_key },
                            nl.instances,
                        );
                    }
                    let layer_keys: Vec<Option<u64>> = (0..total_layers)
                        .map(|index| renderer.note_layer_cache_key(index))
                        .collect();

                    // Draw + submit
                    let mut encoder =
                        device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("render_thread_frame"),
                        });
                    renderer.set_target_capacity(cap_w, cap_h);
                    renderer.draw(&mut encoder, &target_view, job.viewport.0, job.viewport.1);
                    #[cfg(feature = "test-support")]
                    test_pause_thread.wait_while_paused_before_commit();
                    if !running_clone.load(Ordering::Relaxed) {
                        let mut state = match shared_clone.lock() {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                        state.note_layer_keys = layer_keys;
                        break;
                    }
                    // 与 update_target 共用目标锁：确认代次与文档仍匹配后立即提交，
                    // 旧文档/旧尺寸任务不得写进正在复用的目标视图。锁只覆盖提交，
                    // 不覆盖上传/绘制/GPU 完成；queue.submit 触发的旧完成回调只锁
                    // shared，不会反序等待 target_lock。
                    let target_guard = match target_lock_thread.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    let target_ok = {
                        let state = match shared_clone.lock() {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                        state.target_generation == job_generation
                            && state.target_doc_id == job_doc_id
                            && state.target_epoch == job.target_epoch
                    };
                    if !target_ok {
                        {
                            let mut state = match shared_clone.lock() {
                                Ok(g) => g,
                                Err(p) => p.into_inner(),
                            };
                            state.note_layer_keys = layer_keys;
                        }
                        drop(target_guard);
                        #[cfg(feature = "test-support")]
                        test_pause_thread.update_signal(|s| {
                            s.commit_completed = s.commit_completed.saturating_add(1);
                            s.commit_rejections = s.commit_rejections.saturating_add(1);
                        });
                        continue;
                    }
                    queue.submit(std::iter::once(encoder.finish()));
                    let wake = {
                        let mut state = match shared_clone.lock() {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                        state.submitted_generation = job_generation;
                        state.submitted_doc_id = job_doc_id;
                        state.note_layer_keys = layer_keys;
                        state.submitted_meta = Some(SubmittedFrameMeta {
                            generation: job_generation,
                            doc_id: job_doc_id,
                            target_epoch: job.target_epoch,
                            content_key: job_content_key,
                            data_sig: job.data_sig,
                            style_sig: job.style_sig,
                            hidden_hash: job.hidden_hash,
                            hidden_empty: job.hidden_empty,
                            hidden_keys: job.hidden_keys,
                            viewport: job.viewport,
                            uv_max: job.uv_max,
                            uniforms: job.uniforms,
                            target_token: state.target_token,
                            lod_block: job.lod_block,
                        });
                        #[cfg(feature = "test-support")]
                        {
                            state.submitted_jobs = state.submitted_jobs.saturating_add(1);
                        }
                        state.wake.clone()
                    };
                    drop(target_guard);
                    #[cfg(feature = "test-support")]
                    test_pause_thread.update_signal(|s| {
                        s.submitted_jobs = s.submitted_jobs.saturating_add(1);
                        s.commit_completed = s.commit_completed.saturating_add(1);
                    });
                    // 提交即完成“合法画面已入队”：同队列顺序保证后续 egui 采样可展示，
                    // 不依赖 GPU 完成回调或 UI 主动 poll。锁外唤醒。
                    if let Some(wake) = wake {
                        wake();
                    }
                    #[cfg(feature = "test-support")]
                    test_pause_thread.wait_while_paused_after_submit();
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
            target_lock,
            last_sent,
            #[cfg(feature = "test-support")]
            test_pause,
            #[cfg(feature = "test-support")]
            test_sent_jobs: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            #[cfg(feature = "test-support")]
            test_before_seal_hook: Arc::new(Mutex::new(None)),
            #[cfg(feature = "test-support")]
            test_after_seal_hook: Arc::new(Mutex::new(None)),
        }
    }

    /// Send a render job to the render thread, skipping byte-identical repeats so
    /// completion wakeups cannot loop on an idle UI.
    pub fn send_job(&self, mut job: RenderJob) {
        let epoch = match self.shared.lock() {
            Ok(g) => g.target_epoch,
            Err(p) => p.into_inner().target_epoch,
        };
        job.target_epoch = epoch;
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
        if self.job_tx.send(job).is_ok() {
            #[cfg(feature = "test-support")]
            self.test_sent_jobs.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Update the target texture view / document identity (called by `RenderContext`
    /// on resize and by the view when the active document changes). Same generation
    /// keeps the target view but still updates the document identity so in-flight
    /// jobs from the previous document are rejected instead of writing the reused
    /// target view.
    pub fn update_target(
        &self,
        view: wgpu::TextureView,
        width: u32,
        height: u32,
        generation: u64,
        doc_id: u64,
    ) {
        self.update_target_with_token(view, width, height, generation, doc_id, 0);
    }

    /// 更新渲染线程写入目标。`token != 0` 时按纹理身份判断视图切换（同代次
    /// 同文档的后缓冲轮换也必须换代 epoch 并清空已提交事实）；`token == 0`
    /// 保持旧调用方按 generation/doc 判断的语义。
    pub fn update_target_with_token(
        &self,
        view: wgpu::TextureView,
        width: u32,
        height: u32,
        generation: u64,
        doc_id: u64,
        token: u64,
    ) {
        self.update_target_with_capacity(
            view,
            (width, height),
            (width, height),
            generation,
            doc_id,
            token,
        );
    }

    /// 更新目标纹理：`viewport` 为有效物理视口，`capacity` 为目标纹理实际容量。
    /// 同容量下视口变化不换代；容量/目标视图切换换代 epoch 并清空提交事实。
    pub fn update_target_with_capacity(
        &self,
        view: wgpu::TextureView,
        viewport: (u32, u32),
        capacity: (u32, u32),
        generation: u64,
        doc_id: u64,
        token: u64,
    ) {
        let _target_guard = match self.target_lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let mut state = match self.shared.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let generation_changed = state.target_generation != generation;
        let doc_changed = state.target_doc_id != doc_id;
        let token_changed = token != 0 && state.target_token != token;
        if !generation_changed && !doc_changed && !token_changed {
            return;
        }
        state.target_view = view;
        if generation_changed {
            state.width = viewport.0;
            state.height = viewport.1;
            state.capacity_width = capacity.0.max(1);
            state.capacity_height = capacity.1.max(1);
            state.target_generation = generation;
        }
        if doc_changed {
            state.target_doc_id = doc_id;
        }
        state.target_token = token;
        state.target_epoch = state.target_epoch.wrapping_add(1);
        // 同一目标视图上也换了暂存目标：旧提交事实不再属于新视图。
        state.submitted_generation = 0;
        state.submitted_doc_id = 0;
        state.submitted_meta = None;
        drop(state);
        // 目标切换后旧去重键失效，下一次同内容请求必须能写入新暂存目标。
        if let Ok(mut last) = self.last_sent.lock() {
            *last = None;
        }
    }

    /// UI 侧是否已有同一目标代次/内容指纹的任务处于排队、在途或已提交状态。
    /// 仅用于任务去重，不参与覆盖/呈现判定。
    pub fn is_job_tracked(&self, generation: u64, content_key: u64) -> bool {
        let last = match self.last_sent.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        *last == Some((generation, content_key))
    }

    /// 指定音符层的上传键是否已由渲染线程真实持有；键不匹配时调用方必须携带载荷恢复。
    pub fn note_layer_uploaded(&self, index: usize, cache_key: u64) -> bool {
        if cache_key == 0 {
            return false;
        }
        let state = match self.shared.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        state
            .note_layer_keys
            .get(index)
            .is_some_and(|key| *key == Some(cache_key))
    }

    /// 在唯一临界区内完成：核验当前目标身份与最新提交（同一 token/epoch/
    /// generation/doc 且通过调用方资格判定）→ 撤销旧目标写权并交接给 `handover`
    /// 准备的下一个可写目标 → 清空旧提交事实。`handover` 在锁内只允许做与
    /// RenderContext 交换等不重入本句柄的无阻塞操作，返回下一个可写目标的
    /// `(view, token)`；返回 None 时不改变任何状态且不交换。
    /// 返回值是本次真实发布事实，调用方必须按它绑定实际采样纹理。
    pub fn seal_and_handover<A, H>(
        &self,
        expected_generation: u64,
        expected_doc_id: u64,
        expected_token: u64,
        accept: A,
        handover: H,
    ) -> Option<SubmittedFrameMeta>
    where
        A: FnOnce(&SubmittedFrameMeta) -> bool,
        H: FnOnce() -> Option<(wgpu::TextureView, u64)>,
    {
        let target_guard = match self.target_lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let meta = {
            let mut state = match self.shared.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if state.target_generation != expected_generation
                || state.target_doc_id != expected_doc_id
                || state.target_token != expected_token
            {
                return None;
            }
            let meta = state.submitted_meta?;
            if meta.generation != expected_generation
                || meta.doc_id != expected_doc_id
                || meta.target_epoch != state.target_epoch
                || meta.target_token != expected_token
            {
                return None;
            }
            if !accept(&meta) {
                return None;
            }
            let (next_view, next_token) = handover()?;
            state.target_view = next_view;
            state.target_token = next_token;
            // 同一代次下交换前后暂存目标：推进 epoch 封存旧目标并阻断其中
            // 所有在途任务写入；旧提交事实随旧目标一起失效。
            state.target_epoch = state.target_epoch.wrapping_add(1);
            state.submitted_generation = 0;
            state.submitted_doc_id = 0;
            state.submitted_meta = None;
            meta
        };
        // 目标身份已交接：旧去重键不再代表新暂存目标。
        if let Ok(mut last) = self.last_sent.lock() {
            *last = None;
        }
        drop(target_guard);
        Some(meta)
    }

    /// 当前目标视图 epoch；仅用于诊断与测试。
    #[cfg(test)]
    pub fn target_epoch(&self) -> u64 {
        let state = match self.shared.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        state.target_epoch
    }

    /// 当前目标代次/文档是否已经成功提交过一帧合法画面（`queue.submit` 已入队）。
    /// 同队列顺序保证随后 egui 采样看到它，不要求最新内容指纹或 GPU 完成回调。
    pub fn is_target_submitted(&self, generation: u64, doc_id: u64) -> bool {
        let state = match self.shared.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        state.target_generation == generation
            && state.target_doc_id == doc_id
            && state.submitted_generation == generation
            && state.submitted_doc_id == doc_id
    }

    #[cfg(feature = "test-support")]
    pub fn test_sent_jobs(&self) -> u64 {
        self.test_sent_jobs.load(Ordering::Relaxed)
    }

    #[cfg(feature = "test-support")]
    pub fn test_submitted_jobs(&self) -> u64 {
        let state = match self.shared.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        state.submitted_jobs
    }

    #[cfg(feature = "test-support")]
    pub fn set_test_paused(&self, paused: bool) {
        self.test_pause.set(paused);
    }

    #[cfg(feature = "test-support")]
    pub fn test_before_job_waiting(&self) -> bool {
        self.test_pause.waiting_before_job.load(Ordering::Acquire)
    }

    /// 暂停在 `queue.submit` 之后、完成回调注册之前：用于验证提交即唤醒
    /// 与展示不依赖 GPU 完成回调。
    #[cfg(feature = "test-support")]
    pub fn set_test_paused_after_submit(&self, paused: bool) {
        self.test_pause.set_after_submit(paused);
    }

    /// 暂停在 GPU 编码完成之后、最终目标校验与 queue.submit 之前（空实例等
    /// 已上传）。用于确定性控制“旧任务已画/已上传但尚未提交”的交错。
    #[cfg(feature = "test-support")]
    pub fn set_test_paused_before_commit(&self, paused: bool) {
        self.test_pause.set_before_commit(paused);
    }

    #[cfg(feature = "test-support")]
    pub fn wait_test_before_commit_waiting(&self) {
        self.test_pause.wait_before_commit_waiting();
    }

    #[cfg(feature = "test-support")]
    pub fn wait_test_submitted_jobs_at_least(&self, target: u64) {
        self.test_pause.wait_submitted_jobs_at_least(target);
    }

    #[cfg(feature = "test-support")]
    pub fn wait_test_commit_completed_at_least(&self, target: u64) {
        self.test_pause.wait_commit_completed_at_least(target);
    }

    #[cfg(feature = "test-support")]
    pub fn test_signal_snapshot(&self) -> (bool, u64, u64, u64) {
        self.test_pause.signal_snapshot()
    }

    #[cfg(feature = "test-support")]
    pub fn set_test_before_seal_hook(&self, hook: TestHandleHookSlot) {
        *self
            .test_before_seal_hook
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = hook;
    }

    #[cfg(feature = "test-support")]
    pub fn set_test_after_seal_hook(&self, hook: TestHandleHookSlot) {
        *self
            .test_after_seal_hook
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = hook;
    }

    #[cfg(feature = "test-support")]
    pub fn run_test_before_seal_hook(&self) {
        let hook = self
            .test_before_seal_hook
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if let Some(hook) = hook {
            hook(self);
        }
    }

    #[cfg(feature = "test-support")]
    pub fn run_test_after_seal_hook(&self) {
        let hook = self
            .test_after_seal_hook
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if let Some(hook) = hook {
            hook(self);
        }
    }

    /// Shut down the render thread.
    pub fn shutdown(&self) {
        self.running.store(false, Ordering::Release);
        #[cfg(feature = "test-support")]
        {
            self.test_pause.set(false);
            self.test_pause.set_after_submit(false);
            self.test_pause.set_before_commit(false);
        }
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
        payload_attached: false,
    };
    let full = |key| NoteLayerData {
        instances: vec![crate::vertex::NoteInstance {
            start_tick: 1,
            end_tick: 8,
            packed: 0,
        }],
        payload_attached: true,
        ..layer(key, false)
    };
    let mut same = layer(2, false);
    same.inherit_pending(full(2));
    assert_eq!(same.instances.len(), 1);
    assert!(same.payload_attached);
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
