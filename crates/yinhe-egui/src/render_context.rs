use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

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

/// 根据请求显示尺寸与纹理实际尺寸计算 UV 上限。
fn preview_uv_max(
    requested_width: u32,
    requested_height: u32,
    actual_width: u32,
    actual_height: u32,
) -> egui::Pos2 {
    egui::pos2(
        axis_uv_max(requested_width, actual_width),
        axis_uv_max(requested_height, actual_height),
    )
}

/// Manages the wgpu device/queue shared with eframe, and an offscreen render target.
pub struct RenderContext {
    wgpu_state: Arc<eframe::egui_wgpu::RenderState>,
    /// 当前显示/渲染的目标。
    front: RenderTarget,
    /// 可选第二目标（双缓冲 back），按需通过 `ensure_back_view` 创建。
    back: Option<RenderTarget>,
    /// 环形增量画布目标（比视口略大，按需创建；独立于 front/back 渐进缓冲）。
    ring: Option<RenderTarget>,
    /// 每次实际重建目标（`recreate_target`）递增；尺寸未变和 front/back 交换不递增。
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
}

impl RenderContext {
    pub fn new(cc: &eframe::CreationContext<'_>, width: u32, height: u32) -> Self {
        let wgpu_state: Arc<eframe::egui_wgpu::RenderState> = cc
            .wgpu_render_state
            .clone()
            .expect("wgpu backend required")
            .into();
        let device = &wgpu_state.device;
        let format = wgpu_state.target_format;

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
            back: None,
            ring: None,
            target_generation: 1,
            width,
            height,
            needs_render: true, // fresh texture, needs first render
            device_lost,
        }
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
        let device = &wgpu_state.device;
        let format = wgpu_state.target_format;

        // 共享的 device-lost 回调（同一 device 只注册一次，见 `DEVICE_LOST`）。
        let device_lost = shared_device_lost(device);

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
            back: None,
            ring: None,
            target_generation: 1,
            width,
            height,
            needs_render: true,
            device_lost,
        }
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
            egui_renderer.free_texture(&self.front.texture_id);
            let mut old_size_bytes = self.front.size_bytes;
            if let Some(back) = self.back.take() {
                egui_renderer.free_texture(&back.texture_id);
                old_size_bytes = old_size_bytes.saturating_add(back.size_bytes);
            }
            if let Some(ring) = self.ring.take() {
                egui_renderer.free_texture(&ring.texture_id);
                old_size_bytes = old_size_bytes.saturating_add(ring.size_bytes);
            }

            // The old textures are about to be dropped; subtract their tracked
            // size before the new one is created.
            yinhe_memtrace::sub_gpu_resource(old_size_bytes);

            self.front = Self::create_target(device, &mut egui_renderer, format, width, height);
            self.back = None;
            self.width = width;
            self.height = height;
            self.needs_render = true; // fresh texture, must re-render
            self.target_generation = self.target_generation.wrapping_add(1);
        });
    }

    /// Resize the offscreen texture if needed.
    ///
    /// 尺寸双向跟随：GUI 缩放（zoom_factor）或窗口 resize 改变 ppp 后，
    /// 视口像素尺寸可能变大也可能变小，必须双向重建。旧实现用
    /// `shrink_to_fit_on_next_size` 延迟缩小，但该 flag 从未被置位，
    /// 导致纹理只增不减——GUI 缩放调小后 uv_max < 1，内容被放大显示。
    pub fn ensure_size(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }

        // 与 create_target 相同的设备上限裁剪：否则超限尺寸会每帧触发 recreate。
        let max_dim = self.wgpu_state.device.limits().max_texture_dimension_2d;
        let width = width.min(max_dim).max(1);
        let height = height.min(max_dim).max(1);

        if width != self.width || height != self.height {
            self.recreate_target(width, height);
        }
    }

    /// 当前纹理的实际像素尺寸（可能因 GPU 尺寸上限被裁剪）。
    /// 渲染线程的目标视口必须用实际尺寸，否则视口超出纹理会裁剪内容。
    pub fn actual_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// 目标代次：每次实际重建纹理（`recreate_target`）递增；尺寸未变和
    /// front/back 交换不递增。
    pub fn target_generation(&self) -> u64 {
        self.target_generation
    }

    /// 确保 `back` 目标存在（按当前 `width`/`height`/格式创建并注册 egui 纹理，
    /// 计入 memtrace），返回其视图的克隆。
    ///
    /// `device_lost` 时无法安全创建新纹理，回退返回当前 `front` 的视图克隆，
    /// 调用方不应在设备丢失后使用该结果做渲染；此时 `swap_front_back` 也是 no-op。
    pub fn ensure_back_view(&mut self) -> wgpu::TextureView {
        if self.device_lost.load(Ordering::Relaxed) {
            return self.front.view.clone();
        }
        if let Some(back) = &self.back {
            return back.view.clone();
        }

        let format = self.wgpu_state.target_format;
        let device = &self.wgpu_state.device;
        let mut egui_renderer = self.wgpu_state.renderer.write();
        let back = Self::create_target(device, &mut egui_renderer, format, self.width, self.height);
        let view = back.view.clone();
        self.back = Some(back);
        view
    }

    /// 确保 `back` 存在后交换 `front`/`back`（纹理、view、texture_id、size_bytes
    /// 全部交换）。`device_lost` 或无 `back` 时 no-op。
    ///
    /// swap 不改变 `target_generation`（两个目标同尺寸、同格式），也不改变
    /// `needs_render`，由调用方决定交换后的缓冲是否需要重新渲染。
    ///
    /// 注意：任何持有 `preview_view()` 克隆的外部线程（例如 `render_thread`）
    /// 必须在 swap 后重新获取并更新目标，否则会继续写入旧的 front 纹理。
    pub fn swap_front_back(&mut self) {
        if self.device_lost.load(Ordering::Relaxed) {
            return;
        }
        self.ensure_back_view();
        if self.device_lost.load(Ordering::Relaxed) {
            return;
        }
        let Some(next_front) = self.back.take() else {
            return;
        };
        self.back = Some(std::mem::replace(&mut self.front, next_front));
    }

    /// 确保环形增量目标存在且尺寸匹配（按设备上限裁剪后返回实际尺寸）。
    ///
    /// 独立于 front/back：渐进路径仍用 front/back，增量条带路径使用 ring；
    /// 两者互不覆盖。设备丢失或尺寸为 0 时返回 `(0, 0)`。
    pub fn ensure_ring_target(&mut self, width: u32, height: u32) -> (u32, u32) {
        if width == 0 || height == 0 || self.device_lost.load(Ordering::Relaxed) {
            return (0, 0);
        }
        let max_dim = self.wgpu_state.device.limits().max_texture_dimension_2d;
        let width = width.min(max_dim).max(1);
        let height = height.min(max_dim).max(1);
        if let Some(ring) = &self.ring
            && ring.texture.width() == width
            && ring.texture.height() == height
        {
            return (width, height);
        }
        let format = self.wgpu_state.target_format;
        let device = &self.wgpu_state.device;
        let mut egui_renderer = self.wgpu_state.renderer.write();
        let mut old_bytes = 0u64;
        if let Some(old) = self.ring.take() {
            egui_renderer.free_texture(&old.texture_id);
            old_bytes = old.size_bytes;
        }
        if old_bytes > 0 {
            yinhe_memtrace::sub_gpu_resource(old_bytes);
        }
        let ring = Self::create_target(device, &mut egui_renderer, format, width, height);
        self.ring = Some(ring);
        (width, height)
    }

    pub fn ring_size(&self) -> Option<(u32, u32)> {
        self.ring
            .as_ref()
            .map(|r| (r.texture.width(), r.texture.height()))
    }

    pub fn ring_view(&self) -> Option<&wgpu::TextureView> {
        self.ring.as_ref().map(|r| &r.view)
    }

    /// 把 front 视口的物理像素区域复制到 ring 顶部（bias=0 的环形初始内容）。
    ///
    /// 仅在伪影验证为同尺寸/同格式时执行；不阻塞等待 GPU。
    pub fn copy_front_to_ring(&self) -> bool {
        let Some(ring) = self.ring.as_ref() else {
            return false;
        };
        if self.device_lost.load(Ordering::Relaxed) {
            return false;
        }
        let width = self.width.min(ring.texture.width());
        let height = self.height.min(ring.texture.height());
        if width == 0 || height == 0 {
            return false;
        }
        let mut enc = self
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ring_seed_from_front"),
            });
        enc.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.front.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: &ring.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.queue().submit(std::iter::once(enc.finish()));
        true
    }

    /// 在 ring 纹理上按多个目标/UV 片段绘制（用于环形位图的无缝采样）。
    pub fn paint_ring_pieces(
        &self,
        painter: &egui::Painter,
        content_rect: egui::Rect,
        pieces: &[(egui::Rect, egui::Rect)],
    ) {
        let Some(ring) = self.ring.as_ref() else {
            return;
        };
        let clip = content_rect.intersect(painter.clip_rect());
        let p = painter.with_clip_rect(clip);
        for (dest, uv) in pieces {
            p.image(ring.texture_id, *dest, *uv, egui::Color32::WHITE);
        }
    }

    pub fn preview_texture_id(&self) -> egui::TextureId {
        self.front.texture_id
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

    /// 当前 `front` 目标的视图。
    ///
    /// 外部渲染线程若持有该视图的克隆，必须在 `swap_front_back` 后重新获取
    /// 并更新目标。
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

        let uv_max = preview_uv_max(width, height, self.width, self.height);

        let do_render = self.needs_render || content_changed;

        if do_render {
            let mut encoder = self
                .device()
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(label) });
            // 视口用纹理实际尺寸（可能小于期望尺寸），避免渲染目标外裁剪
            renderer.draw(&mut encoder, self.preview_view(), self.width, self.height);
            self.queue().submit(std::iter::once(encoder.finish()));
            renderer.notify_submitted();
            self.needs_render = false;
        }

        painter.image(
            self.preview_texture_id(),
            rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), uv_max),
            egui::Color32::WHITE,
        );
    }

    /// Paint the offscreen texture into egui **without** doing any GPU work.
    ///
    /// Used when a `RenderThreadHandle` is performing the GPU rendering
    /// asynchronously.  This method only displays the latest texture content.
    pub fn paint_texture_only(
        &self,
        width: u32,
        height: u32,
        painter: &egui::Painter,
        rect: egui::Rect,
    ) {
        let uv_max = preview_uv_max(width, height, self.width, self.height);
        let uv_rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), uv_max);
        self.paint_front_placed(painter, painter.clip_rect(), rect, uv_rect);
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
    fn axis_uv_max_edges() {
        assert_eq!(axis_uv_max(50, 100), 0.5);
        assert_eq!(axis_uv_max(100, 100), 1.0);
        assert_eq!(axis_uv_max(200, 100), 1.0);
        assert_eq!(axis_uv_max(0, 100), 0.0);
        assert_eq!(axis_uv_max(0, 0), 1.0);
        assert_eq!(axis_uv_max(100, 0), 1.0);
    }

    #[test]
    fn preview_uv_max_matches_legacy_formula() {
        let max = preview_uv_max(50, 200, 100, 100);
        assert_eq!(max, egui::pos2(0.5, 1.0));
        let full = preview_uv_max(100, 100, 100, 100);
        assert_eq!(full, egui::pos2(1.0, 1.0));
    }
}
