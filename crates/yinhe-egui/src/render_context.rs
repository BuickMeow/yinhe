use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

/// 内容层每帧向公共纹理层报告的呈现结论（不含视图专属几何/调度规则）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Presentation {
    /// 当前目标已有一帧可安全展示的画面（最新内容或明确预览），可结束尺寸交接。
    Ready,
    /// 新内容尚未准备好：保留当前目标/尺寸交接预览，继续后台推进并等待唤醒。
    Pending,
    /// 合法空内容或显式失效：不得继续展示旧画面。
    Cleared,
}

/// 可选 UI 上下文：有上下文时在后台结果/提交完成后请求重绘，
/// 无上下文（基准、无头测试）时保持无操作。
#[derive(Clone, Default)]
pub(crate) struct UiWake(Option<egui::Context>);

impl UiWake {
    pub(crate) fn from_ctx(ctx: &egui::Context) -> Self {
        Self(Some(ctx.clone()))
    }

    #[cfg(test)]
    pub(crate) fn new(ctx: Option<egui::Context>) -> Self {
        Self(ctx)
    }

    pub(crate) fn is_some(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn notify(&self) {
        if let Some(ctx) = &self.0 {
            ctx.request_repaint();
        }
    }

    pub(crate) fn automation_wake(&self) -> Option<yinhe_wgpu::AutomationCurveWake> {
        let ctx = self.0.clone()?;
        Some(Box::new(move || ctx.request_repaint()))
    }

    pub(crate) fn context(&self) -> Option<&egui::Context> {
        self.0.as_ref()
    }
}

/// 全局 device-lost 标志：同一 device 只注册一次回调，所有 `RenderContext`
/// 共享同一个 `Arc<AtomicBool>`。
///
/// `wgpu::Device::set_device_lost_callback` 是替换式 API，若每个 RenderContext
/// 各注册一次，后创建者（如自动化面板）会覆盖先注册的回调，导致主视口再也
/// 检测不到设备丢失。这里用进程级 `OnceLock` 保证只注册一次、全员可见。
static DEVICE_LOST: OnceLock<Arc<AtomicBool>> = OnceLock::new();

/// 查询全局 device-lost 标志（尚未注册回调时恒为 false）。
pub(crate) fn device_lost_global() -> bool {
    DEVICE_LOST.get().is_some_and(|f| f.load(Ordering::Relaxed))
}

/// 取得（首次调用时创建并注册回调）共享的 device-lost 标志。
fn shared_device_lost(device: &wgpu::Device) -> Arc<AtomicBool> {
    DEVICE_LOST
        .get_or_init(|| {
            let flag = Arc::new(AtomicBool::new(false));
            let f = Arc::clone(&flag);
            device.set_device_lost_callback(move |reason, msg| {
                tracing::error!("wgpu device lost: {reason:?} — {msg}");
                f.store(true, Ordering::Relaxed);
            });
            flag
        })
        .clone()
}

/// Calculate the byte size of a 2D texture with the given format and dimensions.
fn texture_byte_size(format: wgpu::TextureFormat, width: u32, height: u32, samples: u32) -> u64 {
    let bpp = match format {
        wgpu::TextureFormat::R8Unorm
        | wgpu::TextureFormat::R8Snorm
        | wgpu::TextureFormat::R8Uint
        | wgpu::TextureFormat::R8Sint => 1,
        wgpu::TextureFormat::R16Uint
        | wgpu::TextureFormat::R16Sint
        | wgpu::TextureFormat::R16Float
        | wgpu::TextureFormat::Rg8Unorm
        | wgpu::TextureFormat::Rg8Snorm
        | wgpu::TextureFormat::Rg8Uint
        | wgpu::TextureFormat::Rg8Sint => 2,
        wgpu::TextureFormat::R32Uint
        | wgpu::TextureFormat::R32Sint
        | wgpu::TextureFormat::R32Float
        | wgpu::TextureFormat::Rg16Uint
        | wgpu::TextureFormat::Rg16Sint
        | wgpu::TextureFormat::Rg16Float
        | wgpu::TextureFormat::Rgba8Unorm
        | wgpu::TextureFormat::Rgba8UnormSrgb
        | wgpu::TextureFormat::Rgba8Snorm
        | wgpu::TextureFormat::Rgba8Uint
        | wgpu::TextureFormat::Rgba8Sint
        | wgpu::TextureFormat::Bgra8Unorm
        | wgpu::TextureFormat::Bgra8UnormSrgb => 4,
        wgpu::TextureFormat::Rg32Uint
        | wgpu::TextureFormat::Rg32Sint
        | wgpu::TextureFormat::Rg32Float
        | wgpu::TextureFormat::Rgba16Uint
        | wgpu::TextureFormat::Rgba16Sint
        | wgpu::TextureFormat::Rgba16Float => 8,
        wgpu::TextureFormat::Rgba32Uint
        | wgpu::TextureFormat::Rgba32Sint
        | wgpu::TextureFormat::Rgba32Float => 16,
        _ => 4, // conservative fallback
    };
    (width as u64)
        .saturating_mul(height as u64)
        .saturating_mul(bpp)
        .saturating_mul(samples.max(1) as u64)
}

/// 一个离屏渲染目标：纹理、视图、注册到 egui 的 texture id 及追踪的字节数。
struct RenderTarget {
    /// 持有纹理以防底层资源被提前释放；仅视图不足以表达所有权。
    #[allow(dead_code)]
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    texture_id: egui::TextureId,
    size_bytes: u64,
    width: u32,
    height: u32,
    /// 进程内唯一的纹理身份，用于判断异步目标是否已切换。
    token: u64,
}

fn next_target_token() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// 计算单轴 UV 上限：请求尺寸超过实际纹理尺寸时钳到 1.0，避免采样越界。
fn axis_uv_max(requested: u32, actual: u32) -> f32 {
    // 与旧逻辑 `(requested / actual).min(1.0)` 等价：actual == 0 时
    // inf/NaN 经 `min(1.0)` 结果均为 1.0。
    if actual == 0 {
        return 1.0;
    }
    (requested as f32 / actual as f32).min(1.0)
}

/// 一帧渲染目标的公共几何事实：实际纹理尺寸、目标代次与请求尺寸对应的 UV 上限。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CanvasFrameInfo {
    /// 当前有效绘制视口物理尺寸（min(请求尺寸, 纹理容量)）。
    pub actual: (u32, u32),
    /// 物理纹理容量尺寸（可大于当前逻辑视口，支持动画期间复用）。
    pub capacity: (u32, u32),
    pub generation: u64,
    pub uv_max: (f32, f32),
}

/// 一次已提交 GPU 工作的完成信号；按需记录完成时刻并可广播 UI 唤醒。
pub(crate) struct GpuCompletion {
    pub(crate) done: Arc<AtomicBool>,
    pub(crate) done_at: Option<Arc<Mutex<Option<Instant>>>>,
}

impl GpuCompletion {
    pub(crate) fn watch(queue: &wgpu::Queue, wake: Option<&UiWake>, capture_time: bool) -> Self {
        let done = Arc::new(AtomicBool::new(false));
        let done_at = capture_time.then(|| Arc::new(Mutex::new(None)));
        let done2 = Arc::clone(&done);
        let done_at2 = done_at.clone();
        let wake = wake.cloned();
        queue.on_submitted_work_done(move || {
            if let Some(slot) = done_at2
                && let Ok(mut guard) = slot.lock()
            {
                *guard = Some(Instant::now());
            }
            done2.store(true, Ordering::Release);
            if let Some(wake) = &wake {
                wake.notify();
            }
        });
        Self { done, done_at }
    }

    pub(crate) fn is_done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }

    pub(crate) fn wait_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.done)
    }

    pub(crate) fn take_done_at(&self) -> Option<Instant> {
        self.done_at
            .as_ref()
            .and_then(|slot| slot.lock().ok().and_then(|mut guard| guard.take()))
    }
}

/// Manages the wgpu device/queue shared with eframe, and an offscreen render target.
pub struct RenderContext {
    wgpu_state: Arc<eframe::egui_wgpu::RenderState>,
    /// 当前渲染目标（尺寸为最新请求尺寸）。
    front: RenderTarget,
    /// 尺寸切换后尚未被新画面接管的上一张已显示纹理。内容层在新目标画出
    /// 有效画面（或明确清空）后调用 `apply_presentation(Ready/Cleared)` 释放；
    /// 交接期间显示它，避免面板展开收起/窗口缩放出现空白帧。
    retired: Option<RenderTarget>,
    /// retired 中是否确实包含一帧可展示画面（初始未渲染目标被替换时为空）。
    retired_has_frame: bool,
    /// 当前 front 目标是否已有一帧可展示画面；尺寸切换后清零，提交后置位。
    front_has_frame: bool,
    /// 当前 front 所属文档身份：切换文档必须立即阻断旧画面展示。
    document_id: Option<u64>,
    /// 按需后缓冲：仅超预算整帧重建且需要隐藏渐进绘制时临时创建；
    /// 交换后释放，稳态不常驻。连续缩放取消旧任务时复用已有 back。
    back: Option<RenderTarget>,
    /// 每次实际重建目标（`recreate_target`）递增；尺寸未变不递增。
    target_generation: u64,
    width: u32,
    height: u32,
    /// True when the offscreen texture has been recreated and needs a full
    /// GPU render pass before it can be displayed. Set by `recreate_target`
    /// and cleared by `paint()` when it performs a render.
    needs_render: bool,
    /// Set to true by the device-lost callback. When true, GPU operations are
    /// skipped to avoid blocking the main thread on a lost device.
    device_lost: Arc<AtomicBool>,
    /// 测试用：back 实际创建次数（验证连续取消复用 back、不反复申请释放）。
    #[cfg(test)]
    back_allocations: u32,
}

impl RenderContext {
    pub fn new(cc: &eframe::CreationContext<'_>, width: u32, height: u32) -> Self {
        let wgpu_state: Arc<eframe::egui_wgpu::RenderState> = cc
            .wgpu_render_state
            .clone()
            .expect("wgpu backend required")
            .into();
        let device = &wgpu_state.device;

        // wgpu 默认把未捕获错误当 fatal 直接 panic，而这个 panic 发生在
        // winit 的 macOS 事件回调（extern "C" 边界）里无法 unwind，整个进程
        // 会 abort。睡眠唤醒后 Metal device 失效时，eframe 内部
        // Surface::configure 的 "wait for GPU idle" 失败就会走这条路。
        // 注册自定义 handler 把错误降级为日志：configure 返回 () 不中断执行，
        // 下一帧 SurfaceError::Lost/Outdated 会由 eframe 自动 reconfigure 恢复。
        device.on_uncaptured_error(Arc::new(|err| {
            tracing::error!("wgpu uncaptured error: {err}");
        }));

        // 共享的 device-lost 回调（同一 device 只注册一次，见 `DEVICE_LOST`）。
        let device_lost = shared_device_lost(device);
        Self::from_parts(wgpu_state, width, height, device_lost)
    }

    /// Create a `RenderContext` from an existing `Arc<RenderState>`.
    ///
    /// This is used for automation panels where the device/queue/format are
    /// derived from an existing `RenderContext` rather than from a
    /// `CreationContext`.
    pub fn from_render_state(
        wgpu_state: Arc<eframe::egui_wgpu::RenderState>,
        width: u32,
        height: u32,
    ) -> Self {
        let device_lost = shared_device_lost(&wgpu_state.device);
        Self::from_parts(wgpu_state, width, height, device_lost)
    }

    fn from_parts(
        wgpu_state: Arc<eframe::egui_wgpu::RenderState>,
        width: u32,
        height: u32,
        device_lost: Arc<AtomicBool>,
    ) -> Self {
        let device = &wgpu_state.device;
        let format = wgpu_state.target_format;
        let front = Self::create_target(
            device,
            &mut wgpu_state.renderer.write(),
            format,
            width,
            height,
        );

        Self {
            wgpu_state,
            front,
            retired: None,
            retired_has_frame: false,
            front_has_frame: false,
            document_id: None,
            back: None,
            target_generation: 1,
            width,
            height,
            needs_render: true,
            device_lost,
            #[cfg(test)]
            back_allocations: 0,
        }
    }

    /// 请求的物理尺寸映射到实际纹理的 UV 上限（尺寸被设备上限裁剪时钳到 1）。
    pub(crate) fn uv_max_for(&self, requested: (u32, u32)) -> (f32, f32) {
        (
            axis_uv_max(requested.0, self.width),
            axis_uv_max(requested.1, self.height),
        )
    }

    /// 当前帧目标几何、代次与 UV 上限的统一快照。
    pub(crate) fn frame_info(&self, requested: (u32, u32)) -> CanvasFrameInfo {
        let (vw, vh) = self.effective_viewport(requested);
        CanvasFrameInfo {
            actual: (vw, vh),
            capacity: (self.width, self.height),
            generation: self.target_generation,
            uv_max: self.uv_max_for(requested),
        }
    }

    /// 请求的物理视口在当前纹理容量下的有效绘制尺寸。
    pub(crate) fn effective_viewport(&self, requested: (u32, u32)) -> (u32, u32) {
        (
            requested.0.min(self.width).max(1),
            requested.1.min(self.height).max(1),
        )
    }

    /// 非阻塞轮询设备完成状态；调用方自行决定是否记录 Tracy/诊断。
    pub(crate) fn poll_device(&self) {
        let _ = self.device().poll(wgpu::PollType::Poll);
    }

    /// 提交调用方已编码的命令并通知时间戳计时器发起异步读回。
    pub(crate) fn submit_commands(
        &self,
        encoder: wgpu::CommandEncoder,
        renderer: &mut yinhe_wgpu::InstanceRenderer,
    ) {
        self.queue().submit(std::iter::once(encoder.finish()));
        renderer.notify_submitted();
    }

    /// Access the shared wgpu `RenderState` (for creating additional
    /// `RenderContext`s, e.g. for automation panels).
    pub fn wgpu_state(&self) -> &Arc<eframe::egui_wgpu::RenderState> {
        &self.wgpu_state
    }

    fn create_target(
        device: &wgpu::Device,
        egui_renderer: &mut eframe::egui_wgpu::Renderer,
        format: wgpu::TextureFormat,
        width: u32,
        height: u32,
    ) -> RenderTarget {
        yinhe_memtrace::with_tag(yinhe_memtrace::AllocTag::Gpu, || {
            // GPU 纹理尺寸硬上限（如 8192）：超限 create_texture 校验失败会 panic。
            // 视口纹理超限时降级为上限尺寸（内容完整显示，仅分辨率降低）。
            let max_dim = device.limits().max_texture_dimension_2d;
            let width = width.min(max_dim).max(1);
            let height = height.min(max_dim).max(1);
            // Provide a linear (non-srgb) view format for backends that require it
            // when TEXTURE_BINDING is used with an sRGB format (e.g. Metal, Vulkan).
            // Without this, creating a shader resource view can fail and cause
            // device loss — especially on window maximize when the texture is large.
            let linear_format = match format {
                wgpu::TextureFormat::Bgra8UnormSrgb => Some(wgpu::TextureFormat::Bgra8Unorm),
                wgpu::TextureFormat::Rgba8UnormSrgb => Some(wgpu::TextureFormat::Rgba8Unorm),
                _ => None,
            };
            let view_formats: &[wgpu::TextureFormat] = if let Some(lf) = &linear_format {
                std::slice::from_ref(lf)
            } else {
                &[]
            };

            let size_bytes = texture_byte_size(format, width, height, 1);
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("pianoroll_preview"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
                view_formats,
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let texture_id =
                egui_renderer.register_native_texture(device, &view, wgpu::FilterMode::Nearest);
            yinhe_memtrace::add_gpu_resource(size_bytes);
            RenderTarget {
                texture,
                view,
                texture_id,
                size_bytes,
                width,
                height,
                token: next_target_token(),
            }
        })
    }

    fn recreate_target(&mut self, width: u32, height: u32) {
        yinhe_memtrace::with_tag(yinhe_memtrace::AllocTag::Gpu, || {
            // Skip if the device was already lost — creating a new texture on a
            // lost device can panic or hang.
            if self.device_lost.load(Ordering::Relaxed) {
                return;
            }

            let format = self.wgpu_state.target_format;
            let device = &self.wgpu_state.device;
            let mut egui_renderer = self.wgpu_state.renderer.write();

            let mut freed_size_bytes = 0u64;
            if let Some(back) = self.back.take() {
                egui_renderer.free_texture(&back.texture_id);
                freed_size_bytes = freed_size_bytes.saturating_add(back.size_bytes);
                drop(back);
            }

            let new_front = Self::create_target(device, &mut egui_renderer, format, width, height);
            let old_front = std::mem::replace(&mut self.front, new_front);

            // 尺寸切换先保留当前显示纹理作为交接预览，直到内容层确认新目标
            // 已画出有效画面（`Presentation::Ready`）或明确清空。若上次交接
            // 尚未完成又再次缩放，中间目标从未显示过，直接释放。
            if self.retired.is_none() {
                self.retired = Some(old_front);
                self.retired_has_frame = self.front_has_frame;
            } else {
                egui_renderer.free_texture(&old_front.texture_id);
                freed_size_bytes = freed_size_bytes.saturating_add(old_front.size_bytes);
                drop(old_front);
            }
            if freed_size_bytes > 0 {
                yinhe_memtrace::sub_gpu_resource(freed_size_bytes);
            }

            self.width = width;
            self.height = height;
            self.needs_render = true; // fresh texture, must re-render
            self.front_has_frame = false;
            self.target_generation = self.target_generation.wrapping_add(1);
            self.plot_back_bytes(0);
        });
    }

    /// Resize the offscreen texture if needed.
    ///
    /// 尺寸双向跟随：GUI 缩放（zoom_factor）或窗口 resize 改变 ppp 后，
    /// 视口像素尺寸可能变大也可能变小，必须双向重建。旧纹理不会立刻释放，
    /// 而是保留为交接预览，直到内容层调用 `apply_presentation(Ready/Cleared)`。
    pub fn ensure_size(&mut self, width: u32, height: u32) {
        self.ensure_capacity((width, height), (width, height));
    }

    /// 以目标容量申请纹理，当前逻辑视口可小于容量。容量未变化时不重建纹理，
    /// 由调用方用 `frame_info(viewport)` 得到有效绘制视口与 UV 裁剪。
    pub fn ensure_capacity(&mut self, viewport: (u32, u32), capacity: (u32, u32)) {
        if viewport.0 == 0 || viewport.1 == 0 || capacity.0 == 0 || capacity.1 == 0 {
            return;
        }
        let max_dim = self.wgpu_state.device.limits().max_texture_dimension_2d;
        let width = capacity.0.max(viewport.0).min(max_dim).max(1);
        let height = capacity.1.max(viewport.1).min(max_dim).max(1);
        if width != self.width || height != self.height {
            self.recreate_target(width, height);
        }
    }

    /// 当前纹理的实际像素尺寸（可能因 GPU 尺寸上限被裁剪）。
    /// 渲染线程的目标视口必须用实际尺寸，否则视口超出纹理会裁剪内容。
    pub fn actual_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// 目标代次：每次实际重建纹理（`recreate_target`）或一次真实渲染模式切换
    /// （复用同一纹理但隔离旧任务/旧完成事实）递增。
    pub fn target_generation(&self) -> u64 {
        self.target_generation
    }

    /// 开始新的目标身份：不重建纹理、不丢弃当前可展示画面，只递增代次，
    /// 使旧模式/旧目标的在途任务和提交事实不再匹配当前目标。
    pub(crate) fn begin_new_target_identity(&mut self) {
        self.target_generation = self.target_generation.wrapping_add(1);
    }

    /// 同步直写前检查：目标代次/文档仍属于当前请求且设备可用，否则不得写入
    /// 可见目标（写后无法撤销）。
    pub(crate) fn can_write_current_target(&self, generation: u64, doc_id: u64) -> bool {
        !self.device_lost.load(Ordering::Relaxed)
            && self.target_generation == generation
            && self.document_id == Some(doc_id)
    }

    /// 当前绑定的文档身份（尚未渲染过任何文档时为 None）。
    pub(crate) fn document_id(&self) -> Option<u64> {
        self.document_id
    }

    /// 当前应显示纹理的 egui id：尺寸交接期间仍是上一张有效画面。
    pub fn preview_texture_id(&self) -> egui::TextureId {
        self.display_target().texture_id
    }

    /// 是否仍保留尺寸交接旧纹理。
    pub(crate) fn has_retired(&self) -> bool {
        self.retired.is_some()
    }

    /// 当前是否存在可安全展示的画面（当前目标已提交或尺寸交接预览仍有效）。
    pub(crate) fn has_displayable_frame(&self) -> bool {
        if self.retired.is_some() {
            self.retired_has_frame
        } else {
            self.front_has_frame
        }
    }

    /// 按内容层结论统一决策纹理接管，避免各视图在未画出新画面时提前
    /// 释放 retired 预览或继续暴露非法旧内容。
    pub(crate) fn apply_presentation(&mut self, state: Presentation) {
        match state {
            Presentation::Ready => {
                self.front_has_frame = true;
                self.adopt_target();
            }
            Presentation::Pending => {}
            Presentation::Cleared => {
                self.front_has_frame = false;
                self.adopt_target();
            }
        }
    }

    /// 同步当前文档身份：切文档立即阻断旧画面展示，等待新文档首帧提交。
    /// 返回本帧是否发生文档切换（首次绑定返回 false）。
    pub(crate) fn sync_document(&mut self, doc_id: u64) -> bool {
        if self.document_id == Some(doc_id) {
            return false;
        }
        let changed = self.document_id.is_some();
        if changed {
            self.apply_presentation(Presentation::Cleared);
        }
        self.document_id = Some(doc_id);
        changed
    }

    /// 采用当前渲染目标作为显示对象并释放尺寸交接保留的旧纹理。
    fn adopt_target(&mut self) {
        self.retired_has_frame = false;
        let Some(retired) = self.retired.take() else {
            return;
        };
        let mut egui_renderer = self.wgpu_state.renderer.write();
        egui_renderer.free_texture(&retired.texture_id);
        yinhe_memtrace::sub_gpu_resource(retired.size_bytes);
        drop(retired);
    }

    fn display_target(&self) -> &RenderTarget {
        self.retired.as_ref().unwrap_or(&self.front)
    }

    #[cfg_attr(not(feature = "tracy"), allow(unused_variables))]
    fn plot_back_bytes(&self, bytes: u64) {
        #[cfg(feature = "tracy")]
        tracy_client::plot!("PR back MB", bytes as f64 / 1_048_576.0);
    }

    /// 按需取得后缓冲视图；已存在时直接复用，不重复分配。
    /// device lost 时返回 None，调用方应退回可见前缓冲路径。
    pub fn ensure_back_view(&mut self) -> Option<wgpu::TextureView> {
        if self.device_lost.load(Ordering::Relaxed) {
            return None;
        }
        if let Some(back) = &self.back {
            return Some(back.view.clone());
        }
        #[cfg(feature = "tracy")]
        let _alloc_span = tracy_client::span!("PR::BackAlloc");
        let format = self.wgpu_state.target_format;
        let device = &self.wgpu_state.device;
        let mut egui_renderer = self.wgpu_state.renderer.write();
        let back = Self::create_target(device, &mut egui_renderer, format, self.width, self.height);
        let view = back.view.clone();
        let bytes = back.size_bytes;
        self.back = Some(back);
        #[cfg(test)]
        {
            self.back_allocations += 1;
        }
        self.plot_back_bytes(bytes);
        Some(view)
    }

    /// 取得 CPU 异步渲染的暂存目标视图与稳定 token；不存在时按当前前缓冲尺寸分配。
    pub fn ensure_staging_target(&mut self) -> Option<(wgpu::TextureView, u64)> {
        let view = self.ensure_back_view()?;
        let token = self.back.as_ref()?.token;
        Some((view, token))
    }

    /// 当前显示的纹理视图（尺寸交接期是 retired，否则 front）。
    pub(crate) fn display_view(&self) -> &wgpu::TextureView {
        &self.display_target().view
    }

    /// 当前显示纹理的实际像素容量尺寸。
    pub(crate) fn display_size(&self) -> (u32, u32) {
        let target = self.display_target();
        (target.width, target.height)
    }

    /// 封存交接：仅当后缓冲 token 与已核验的提交目标一致时，把后缓冲提升
    /// 为前缓冲并把旧前缓冲作为下一个暂存目标返回 `(view, token)`。不修改
    /// 共享提交状态；调用方在渲染线程临界区内完成写权交接，随后按返回的
    /// 呈现事实接管纹理。
    pub(crate) fn swap_staging_target(
        &mut self,
        expected_back_token: u64,
    ) -> Option<(wgpu::TextureView, u64)> {
        if self.back.as_ref()?.token != expected_back_token {
            return None;
        }
        if !self.swap_front_and_back_keep() {
            return None;
        }
        let back = self.back.as_ref()?;
        Some((back.view.clone(), back.token))
    }

    /// 把已提交的暂存后缓冲提升为前缓冲并保留旧前缓冲作为下一暂存目标。
    /// 不释放任一纹理，避免连续帧反复分配；调用方随后按呈现结论决定
    /// retired 预览是否释放。
    pub(crate) fn swap_front_and_back_keep(&mut self) -> bool {
        let Some(next_front) = self.back.take() else {
            return false;
        };
        let old_front = std::mem::replace(&mut self.front, next_front);
        self.back = Some(old_front);
        self.needs_render = false;
        true
    }

    /// 丢弃未使用的后缓冲（数据/布局失效或回到轻负载 whole-frame 绘制时）。
    pub fn release_back(&mut self) {
        let Some(back) = self.back.take() else {
            return;
        };
        #[cfg(feature = "tracy")]
        let _release_span = tracy_client::span!("PR::BackRelease");
        let mut egui_renderer = self.wgpu_state.renderer.write();
        egui_renderer.free_texture(&back.texture_id);
        yinhe_memtrace::sub_gpu_resource(back.size_bytes);
        drop(back);
        self.plot_back_bytes(0);
    }

    /// 交换 front/back 并立即释放旧前缓冲；返回 false 表示没有可交换的后缓冲。
    pub fn swap_and_release_back(&mut self) -> bool {
        if self.device_lost.load(Ordering::Relaxed) {
            return false;
        }
        let Some(next_front) = self.back.take() else {
            return false;
        };
        #[cfg(feature = "tracy")]
        let _release_span = tracy_client::span!("PR::BackSwapRelease");
        let old_front = std::mem::replace(&mut self.front, next_front);
        self.front_has_frame = false;
        let mut egui_renderer = self.wgpu_state.renderer.write();
        egui_renderer.free_texture(&old_front.texture_id);
        yinhe_memtrace::sub_gpu_resource(old_front.size_bytes);
        drop(old_front);
        self.plot_back_bytes(0);
        true
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.wgpu_state.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.wgpu_state.queue
    }

    pub fn target_format(&self) -> wgpu::TextureFormat {
        self.wgpu_state.target_format
    }

    /// Query the underlying Metal driver's current allocated size (macOS only).
    #[cfg(target_os = "macos")]
    pub fn metal_allocated_size(&self) -> Option<u64> {
        unsafe {
            self.device()
                .as_hal::<wgpu::hal::api::Metal>()
                .map(|hal_device| {
                    use objc2_metal::MTLDevice;
                    hal_device.raw_device().currentAllocatedSize() as u64
                })
        }
    }

    /// 当前目标的视图。
    pub fn preview_view(&self) -> &wgpu::TextureView {
        &self.front.view
    }

    /// Render to the offscreen texture and paint it into egui.
    ///
    /// When `render_thread` is `Some`, GPU rendering is done asynchronously
    /// by the render thread and `paint()` only displays the latest texture.
    /// When `render_thread` is `None`, rendering happens synchronously on the
    /// calling thread (legacy mode).
    ///
    /// `content_changed`: caller signals whether CPU-side data (instances,
    /// uniforms, viewport) has changed since the last frame. If false AND the
    /// texture was already rendered (not freshly created), GPU work is skipped
    /// entirely — only `painter.image()` is called to display the existing
    /// texture. This avoids accumulating GPU command buffers when nothing moved.
    ///
    /// Returns early if the GPU device has been lost.
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub fn paint(
        &mut self,
        renderer: &mut yinhe_wgpu::InstanceRenderer,
        width: u32,
        height: u32,
        label: &str,
        painter: &egui::Painter,
        rect: egui::Rect,
        content_changed: bool,
    ) {
        // Guard against operations on a lost device.
        if self.device_lost.load(Ordering::Relaxed) {
            tracing::warn!("wgpu device lost — skipping paint '{}'", label);
            return;
        }

        let uv_max = self.uv_max_for((width, height));

        let do_render = self.needs_render || content_changed;

        if do_render {
            let mut encoder = self
                .device()
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(label) });
            let viewport = self.effective_viewport((width, height));
            renderer.set_target_capacity(self.width, self.height);
            renderer.draw(&mut encoder, self.preview_view(), viewport.0, viewport.1);
            self.submit_commands(encoder, renderer);
            self.needs_render = false;
            // 同步绘制当帧即产生有效画面：按公共呈现结论完成接交接。
            self.apply_presentation(Presentation::Ready);
        }

        if !self.has_displayable_frame() {
            return;
        }
        painter.image(
            self.preview_texture_id(),
            rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(uv_max.0, uv_max.1)),
            egui::Color32::WHITE,
        );
    }

    /// 在当前 `front` 上按指定目标矩形和 UV 矩形绘制，并裁剪到 `clip_rect`。
    ///
    /// `uv_rect` 可为完整或部分 UV（如 `0..uv_max`），由调用方决定；实际裁剪
    /// 区域为 `clip_rect` 与 `painter.clip_rect()` 的交集。
    pub fn paint_front_placed(
        &self,
        painter: &egui::Painter,
        clip_rect: egui::Rect,
        dest_rect: egui::Rect,
        uv_rect: egui::Rect,
    ) {
        if !self.has_displayable_frame() {
            return;
        }
        let clip_rect = clip_rect.intersect(painter.clip_rect());
        painter.with_clip_rect(clip_rect).image(
            self.preview_texture_id(),
            dest_rect,
            uv_rect,
            egui::Color32::WHITE,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl RenderContext {
        pub(crate) fn back_buffer_stats(&self) -> (bool, u64) {
            (
                self.back.is_some(),
                self.back.as_ref().map_or(0, |b| b.size_bytes),
            )
        }

        pub(crate) fn back_allocations(&self) -> u32 {
            self.back_allocations
        }

        pub(crate) fn front_texture(&self) -> &wgpu::Texture {
            &self.front.texture
        }

        pub(crate) fn display_texture(&self) -> &wgpu::Texture {
            &self.display_target().texture
        }
    }

    /// 公共目标几何/代次/UV 与提交完成信号的 GPU 核心回归。
    #[test]
    fn frame_info_tracks_generation_uv_and_completion() {
        let Some(state) = crate::test_support::headless_render_state() else {
            return;
        };
        let mut ctx = RenderContext::from_render_state(state.clone(), 120, 80);
        let info = ctx.frame_info((240, 40));
        assert_eq!(info.actual, (120, 40));
        assert_eq!(info.capacity, (120, 80));
        assert_eq!(info.generation, 1);
        assert_eq!(info.uv_max, (1.0, 0.5));
        assert_eq!(ctx.uv_max_for((60, 160)), (0.5, 1.0));

        let old_id = ctx.preview_texture_id();
        ctx.ensure_size(60, 40);
        let info = ctx.frame_info((60, 40));
        assert_eq!(info.actual, (60, 40));
        assert_eq!(info.generation, 2);
        assert!(ctx.has_retired());
        assert_eq!(ctx.preview_texture_id(), old_id);
        ctx.adopt_target();
        assert!(!ctx.has_retired());
        ctx.ensure_size(60, 40);
        assert_eq!(ctx.target_generation(), 2);
        ctx.ensure_size(0, 0);
        assert_eq!(ctx.actual_size(), (60, 40));

        // 公共呈现结论：Pending 保留旧目标/尺寸预览，Ready 才结束交接，
        // Cleared 立即阻断旧画面（切文档/不兼容布局/合法清空）。
        ctx.apply_presentation(Presentation::Ready);
        assert!(ctx.has_displayable_frame());
        let kept_id = ctx.preview_texture_id();
        ctx.ensure_size(90, 60);
        assert!(ctx.has_retired());
        assert!(ctx.has_displayable_frame());
        assert_eq!(ctx.preview_texture_id(), kept_id);
        ctx.apply_presentation(Presentation::Pending);
        assert!(ctx.has_retired(), "Pending 不得提前释放 retired 预览");
        assert_eq!(ctx.preview_texture_id(), kept_id);
        ctx.apply_presentation(Presentation::Ready);
        assert!(!ctx.has_retired());
        assert!(ctx.has_displayable_frame());
        let front_id = ctx.preview_texture_id();
        // 模式切换换代：不重建纹理/不丢弃可展示画面，只让旧目标代次失效。
        let gen_before = ctx.target_generation();
        ctx.begin_new_target_identity();
        assert_eq!(ctx.target_generation(), gen_before.wrapping_add(1));
        assert!(ctx.has_displayable_frame());
        assert_eq!(ctx.preview_texture_id(), front_id);
        ctx.ensure_size(100, 70);
        ctx.sync_document(1);
        assert!(ctx.sync_document(2), "文档变化必须报告切换");
        assert!(!ctx.sync_document(2));
        assert!(!ctx.has_displayable_frame(), "切文档必须立即失效旧画面");
        assert!(!ctx.has_retired());
        ctx.apply_presentation(Presentation::Ready);
        assert!(ctx.has_displayable_frame());
        assert_ne!(ctx.preview_texture_id(), front_id);

        let completion = GpuCompletion::watch(&state.queue, None, true);
        let encoder = state.device.create_command_encoder(&Default::default());
        state.queue.submit([encoder.finish()]);
        let _ = state.device.poll(wgpu::PollType::wait_indefinitely());
        assert!(completion.is_done());
        assert!(completion.take_done_at().is_some());
    }

    /// 连续尺寸变化复用纹理容量：容量不变时不换代、不重建，帧信息区分
    /// 有效绘制视口与物理容量；容量真正变化时只准备一次新目标。
    #[test]
    fn capacity_reuses_target_across_viewport_changes() {
        let Some(state) = crate::test_support::headless_render_state() else {
            return;
        };
        let mut ctx = RenderContext::from_render_state(state, 320, 132);
        let gen0 = ctx.target_generation();
        ctx.ensure_capacity((320, 132), (320, 226));
        let gen1 = ctx.target_generation();
        assert_eq!(gen1, gen0 + 1, "容量从 132 增到 226 应准备一次目标");
        let info = ctx.frame_info((320, 132));
        assert_eq!(info.capacity, (320, 226));
        assert_eq!(info.actual, (320, 132));
        assert!((info.uv_max.1 - 132.0 / 226.0).abs() < 1e-4);
        for viewport in [(320u32, 160u32), (320, 226), (320, 180), (320, 132)] {
            ctx.ensure_capacity(viewport, (320, 226));
            assert_eq!(ctx.target_generation(), gen1, "容量内视口变化不得重建目标");
            let info = ctx.frame_info(viewport);
            assert_eq!(info.capacity, (320, 226));
            assert_eq!(info.actual, viewport);
            assert!((info.uv_max.1 - viewport.1 as f32 / 226.0).abs() < 1e-4);
        }
        ctx.ensure_capacity((320, 132), (320, 132));
        assert_eq!(
            ctx.target_generation(),
            gen1 + 1,
            "动画结束容量收缩只准备一次目标"
        );
    }

    #[test]
    fn texture_byte_size_rgba8() {
        let size = texture_byte_size(wgpu::TextureFormat::Rgba8Unorm, 100, 100, 1);
        assert_eq!(size, 100 * 100 * 4);
    }

    #[test]
    fn texture_byte_size_r8() {
        let size = texture_byte_size(wgpu::TextureFormat::R8Unorm, 200, 100, 1);
        assert_eq!(size, 200 * 100);
    }

    #[test]
    fn texture_byte_size_rgba32() {
        let size = texture_byte_size(wgpu::TextureFormat::Rgba32Float, 50, 50, 1);
        assert_eq!(size, 50 * 50 * 16);
    }

    #[test]
    fn texture_byte_size_msaa4x() {
        let size = texture_byte_size(wgpu::TextureFormat::Rgba8Unorm, 100, 100, 4);
        assert_eq!(size, 100 * 100 * 4 * 4);
    }

    #[test]
    fn texture_byte_size_1x1() {
        let size = texture_byte_size(wgpu::TextureFormat::Rgba8Unorm, 1, 1, 1);
        assert_eq!(size, 4);
    }

    #[test]
    fn texture_byte_size_rg16() {
        let size = texture_byte_size(wgpu::TextureFormat::Rg16Float, 100, 100, 1);
        assert_eq!(size, 100 * 100 * 4);
    }

    #[test]
    fn axis_uv_max_clamps_only_large_requests() {
        assert_eq!(axis_uv_max(50, 100), 0.5);
        assert_eq!(axis_uv_max(100, 100), 1.0);
        assert_eq!(axis_uv_max(200, 100), 1.0);
        assert_eq!(axis_uv_max(0, 100), 0.0);
        assert_eq!(axis_uv_max(0, 0), 1.0);
        assert_eq!(axis_uv_max(100, 0), 1.0);
    }
}
