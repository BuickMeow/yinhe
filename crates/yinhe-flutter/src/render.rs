//! surface 级渲染资源与每帧渲染（PR 钢琴卷帘 / AR 工程走带）。
//!
//! 渲染线程每帧：
//! 1. 取场景快照（锁内先按视图 `clamp` 视口）；
//! 2. 按视图构建 uniforms / 轨道色 / 音符实例层（缓存键含视图标签，避免串层）；
//! 3. `InstanceRenderer::draw` + present（Fifo 自带节流）。

use std::collections::HashSet;
#[cfg(any(target_os = "android", target_env = "ohos"))]
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(any(target_os = "android", target_env = "ohos"))]
use wgpu::rwh::RawDisplayHandle;
#[cfg(target_os = "android")]
use wgpu::rwh::{AndroidDisplayHandle, AndroidNdkWindowHandle, RawWindowHandle};
#[cfg(target_env = "ohos")]
use wgpu::rwh::{OhosDisplayHandle, OhosNdkWindowHandle, RawWindowHandle};

use yinhe_core::{Selection, TrackKind, YinModel};
use yinhe_mobile_core::effective_visible;
use yinhe_types::{
    ArrangementView, AutomationLane, AutomationPanelView, AutomationTarget, NoteSource,
    PianoRollView, TimelineViewBase,
};
use yinhe_wgpu::pianoroll::build_render_job;
use yinhe_wgpu::{AutomationGhost, InstanceRenderer};

use crate::Gpu;
use crate::OwnedWindow;
use crate::scene::ViewMode;
use crate::theme_colors as tc;

/// 音符层缓存键里的视图标签（防止 PR/AR 切换时缓存串层）。
mod automation;
mod upload;

pub(crate) use automation::*;

use upload::{upload_arrangement, upload_pianoroll};

#[cfg(test)]
mod tests;

const VIEW_TAG_PIANOROLL: u64 = 1;
const VIEW_TAG_ARRANGEMENT: u64 = 2;

/// 呈现端：原生窗口 surface（Android/OpenHarmony）或 Flutter 外部纹理（iOS）。
enum Sink {
    Surface {
        /// 注意 drop 顺序：`surface` 必须在 `window` 之前销毁
        /// （ANativeWindow 需存活到 surface 释放之后；Rust 按声明顺序 drop）。
        surface: wgpu::Surface<'static>,
        config: wgpu::SurfaceConfiguration,
        window: OwnedWindow,
    },
    /// iOS：CVPixelBuffer 的槽位由 Swift 宿主管理（见 `ios.rs`）。
    #[cfg(target_os = "ios")]
    External(crate::ios::IosPresenter),
}

/// 一帧的渲染视图，以及画完后如何交还给系统。
struct Frame {
    view: wgpu::TextureView,
    /// surface 帧：画完必须 present；外部纹理为 None。
    surface: Option<wgpu::SurfaceTexture>,
    /// 外部纹理槽位（iOS 专用）。
    #[cfg(target_os = "ios")]
    slot: i32,
}

/// 用生产端原生窗口建 wgpu surface。
///
/// Android：`ANativeWindow`（SurfaceProducer 的 Surface）；
/// OpenHarmony：`OHNativeWindow`（Flutter-OH 外接纹理的 native window），
/// wgpu 的 GLES 后端已实现 `Rwh::OhosNdk`，Vulkan 暂不支持该 surface。
fn create_raw_surface(gpu: &Gpu, window: &OwnedWindow) -> Option<wgpu::Surface<'static>> {
    // 桌面只为 `cargo clippy --workspace` 能编译（本 crate 只产出移动端库）。
    #[cfg(not(any(target_os = "android", target_env = "ohos")))]
    {
        let _ = (gpu, window);
        None
    }
    #[cfg(any(target_os = "android", target_env = "ohos"))]
    {
        let native = NonNull::new(window.0)?;
        #[cfg(target_os = "android")]
        let (display, handle) = (
            RawDisplayHandle::Android(AndroidDisplayHandle::new()),
            RawWindowHandle::AndroidNdk(AndroidNdkWindowHandle::new(native)),
        );
        #[cfg(target_env = "ohos")]
        let (display, handle) = (
            RawDisplayHandle::Ohos(OhosDisplayHandle::new()),
            RawWindowHandle::OhosNdk(OhosNdkWindowHandle::new(native)),
        );
        // SAFETY: `window` 由 Target 持有，保证存活到 surface 销毁之后。
        match unsafe {
            gpu.instance
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: Some(display),
                    raw_window_handle: handle,
                })
        } {
            Ok(surface) => Some(surface),
            Err(e) => {
                log::error!("创建 surface 失败: {e}");
                None
            }
        }
    }
}

impl Sink {
    /// 用生产端原生窗口建 surface 呈现端。
    ///
    /// `prefer_alpha` = AM 面板：优先 premultiplied 混合模式（Flutter 按预乘
    /// alpha 合成外接纹理）。
    fn surface(gpu: &Gpu, window: OwnedWindow, prefer_alpha: bool) -> Option<Self> {
        let surface = create_raw_surface(gpu, &window)?;

        let caps = surface.get_capabilities(&gpu.adapter);
        // 非 sRGB 附着：让「着色器输出 → GPU 混合 → 存储 → Flutter 预乘合成」
        // 整条链路统一在 sRGB 空间。sRGB 附着会强制 GPU 在线性空间混合，存出
        // 的线性预乘字节被 Flutter 按 sRGB 预乘合成时，AA 边缘像素被行背景
        // 二次提亮（自动化竖线白边的根因）。
        let Some(format) = caps
            .formats
            .iter()
            .copied()
            .find(|f| !f.is_srgb())
            .or_else(|| caps.formats.first().copied())
        else {
            log::error!("surface 无可用格式");
            return None;
        };
        // Mailbox 不排队旧帧：新帧直接替换待呈现帧，降低 wgpu 层延迟；
        // 设备不支持时退回 Fifo，避免创建 surface 失败。
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else {
            log::warn!("设备不支持 Mailbox，回退 Fifo");
            wgpu::PresentMode::Fifo
        };
        let alpha_mode = if prefer_alpha {
            caps.alpha_modes
                .iter()
                .copied()
                .find(|m| {
                    matches!(
                        m,
                        wgpu::CompositeAlphaMode::PreMultiplied
                            | wgpu::CompositeAlphaMode::PostMultiplied
                            | wgpu::CompositeAlphaMode::Inherit
                    )
                })
                .or_else(|| caps.alpha_modes.first().copied())
                .unwrap_or(wgpu::CompositeAlphaMode::Auto)
        } else {
            caps.alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Auto)
        };
        // OHOS 的 OwnedWindow 拿不到真实尺寸（XComponent 由 ArkTS 布局，尺寸走
        // nativeSetSize 上报）：用上报值建交换链，避免先建 1×1 再重配。
        #[cfg(target_env = "ohos")]
        let (init_w, init_h) = {
            let (w, h) = crate::pixel_size();
            (w.max(1), h.max(1))
        };
        #[cfg(not(target_env = "ohos"))]
        let (init_w, init_h) = (window.width(), window.height());
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: init_w,
            height: init_h,
            present_mode,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: vec![],
        };
        surface.configure(&gpu.device, &config);
        log::info!(
            "surface 就绪: {}x{} {format:?} {present_mode:?}",
            config.width,
            config.height
        );
        Some(Self::Surface {
            surface,
            config,
            window,
        })
    }

    /// iOS：外部纹理呈现端（宏尺寸由 `setSize` 上报，槽位由宿主管）。
    #[cfg(target_os = "ios")]
    fn external(kind: i32) -> Self {
        log::info!("外部纹理呈现端就绪: kind={kind}");
        Self::External(crate::ios::IosPresenter::new(kind))
    }

    fn size(&self) -> (u32, u32) {
        match self {
            Self::Surface { config, .. } => (config.width, config.height),
            #[cfg(target_os = "ios")]
            Self::External(p) => p.size(),
        }
    }

    fn format(&self) -> wgpu::TextureFormat {
        match self {
            Self::Surface { config, .. } => config.format,
            // 非 sRGB 视图（与 Android surface 一致）：Flutter 按原始字节做
            // sRGB 空间预乘合成，附着若带 sRGB 会强制 GPU 线性混合产生错位
            // （同 Sink::surface 的注释）。
            #[cfg(target_os = "ios")]
            Self::External(_) => wgpu::TextureFormat::Bgra8Unorm,
        }
    }

    fn window_ptr(&self) -> Option<usize> {
        match self {
            Self::Surface { window, .. } => Some(window.0 as usize),
            #[cfg(target_os = "ios")]
            Self::External(_) => None,
        }
    }

    /// 重配交换链（外部纹理的尺寸由宿主池自行重建，这里只记录）。
    fn resize(&mut self, gpu: &Gpu, w: u32, h: u32) {
        match self {
            Self::Surface {
                surface, config, ..
            } => {
                config.width = w;
                config.height = h;
                surface.configure(&gpu.device, config);
                log::info!("交换链重配置: {w}x{h}");
            }
            #[cfg(target_os = "ios")]
            Self::External(p) => p.set_size(w, h),
        }
    }

    /// 取一帧的渲染视图。
    fn acquire(&mut self, gpu: &Gpu) -> Option<Frame> {
        match self {
            Self::Surface {
                surface, config, ..
            } => {
                let frame = match surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(f)
                    | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
                    wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                        surface.configure(&gpu.device, config);
                        return None;
                    }
                    wgpu::CurrentSurfaceTexture::Timeout
                    | wgpu::CurrentSurfaceTexture::Occluded => return None,
                    wgpu::CurrentSurfaceTexture::Validation => {
                        log::error!("获取帧纹理时发生校验错误");
                        return None;
                    }
                };
                let view = frame
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default());
                Some(Frame {
                    view,
                    surface: Some(frame),
                    #[cfg(target_os = "ios")]
                    slot: -1,
                })
            }
            #[cfg(target_os = "ios")]
            Self::External(p) => {
                let (slot, view) = p.acquire(gpu)?;
                Some(Frame {
                    view,
                    surface: None,
                    slot,
                })
            }
        }
    }

    /// 交还这一帧：surface present / 通知宿主有新帧。
    fn present(&mut self, gpu: &Gpu, frame: Frame) {
        match self {
            Self::Surface { .. } => {
                if let Some(f) = frame.surface {
                    gpu.queue.present(f);
                }
            }
            #[cfg(target_os = "ios")]
            Self::External(p) => p.submit(frame.slot),
        }
    }
}

/// surface 级资源（随 `SetSurface`/`ClearSurface` 创建与销毁）。
pub struct Target {
    sink: Sink,
    renderer: InstanceRenderer,
    /// PR 可见窗口 + key 分桶缓存；滚动在 padding 内只改 uniform。
    pr_note_cache: yinhe_wgpu::NoteLayerCache,
    /// 上一次的文档身份，用于换文档时清掉力度条摘要。
    last_model_epoch: u64,
    fps_start: Instant,
    frames: u32,
}

impl Target {
    fn new(gpu: &Gpu, sink: Sink) -> Self {
        let format = sink.format();
        Self {
            sink,
            renderer: InstanceRenderer::new_with_caps(
                gpu.device.clone(),
                gpu.queue.clone(),
                format,
                gpu.caps,
            ),
            pr_note_cache: yinhe_wgpu::NoteLayerCache::new(VIEW_TAG_PIANOROLL),
            last_model_epoch: 0,
            fps_start: Instant::now(),
            frames: 0,
        }
    }

    /// 生产端窗口指针（用于忽略重复 SetSurface）。
    pub fn window_ptr(&self) -> Option<usize> {
        self.sink.window_ptr()
    }

    /// 供 AM renderer 共享的力度条 LOD 摘要。
    pub fn velocity_summary(&self) -> Option<Arc<yinhe_wgpu::VelocitySummary>> {
        self.renderer.velocity_summary()
    }
}

/// 用生产端原生窗口建立 wgpu surface 与渲染器。
pub fn create_target(gpu: &Gpu, window: OwnedWindow) -> Option<Target> {
    let sink = Sink::surface(gpu, window, false)?;
    Some(Target::new(gpu, sink))
}

/// iOS：外部纹理呈现端（主画布）。
#[cfg(target_os = "ios")]
pub fn create_external_target(gpu: &Gpu, kind: i32) -> Option<Target> {
    Some(Target::new(gpu, Sink::external(kind)))
}

/// 渲染一帧（由渲染线程循环调用；内部自会跳过无效帧）。
pub fn render_frame(gpu: &Gpu, t: &mut Target) {
    let (w, h) = crate::logical_size();
    if w < 1.0 || h < 1.0 {
        return;
    }
    // resize：只重配置交换链（对同一 ANativeWindow 重建 surface 会触发
    // VK_ERROR_NATIVE_WINDOW_IN_USE_KHR；iOS 则是宿主重建纹理池）。
    let pw = crate::pixel_size().0.max(1);
    let ph = crate::pixel_size().1.max(1);
    if t.sink.size() != (pw, ph) {
        t.sink.resize(gpu, pw, ph);
    }
    let (fw, fh) = t.sink.size();

    // 播放位置：先取一次（audio 内部会短暂锁 scene），再进场景锁，
    // 避免在持有场景锁时反向等待音频锁。同一 tick 同时用于跟随滚动和
    // 播放头，保证两者落在同一帧的坐标系里。
    let playing_tick = if crate::audio::is_playing() {
        Some(crate::audio::playback_tick().max(0.0))
    } else {
        None
    };
    let follow_tick = if crate::audio::follow_playhead() {
        playing_tick
    } else {
        None
    };

    // ── 场景快照（锁内按视图 clamp + 取只读数据）──
    let snapshot = {
        let Ok(mut s) = crate::scene::scene().lock() else {
            return;
        };
        match follow_tick {
            Some(tick) => crate::scene::apply_follow(&mut s, w, h, tick),
            None => {
                s.follow_paused = false;
                s.follow_out_since = None;
                s.follow_last_at = None;
                s.follow_anim_until = None;
            }
        }
        // 预览缓动每帧推进；选框视觉位置变化时通知 Flutter 重取 overlay。
        if s.tick_preview_anim() {
            s.overlay_rev = s.overlay_rev.wrapping_add(1);
        }
        let total_ticks = s.total_ticks;
        let num_tracks = s.num_tracks;
        // 首次进入 PR：手机默认 32 键/屏，而不是桌面式的 64 键。
        let first_pr_frame = s.pr_view.viewport_h == 0.0;
        match s.view_mode {
            ViewMode::Pianoroll => {
                s.pr_view.clamp_scroll(w, h, total_ticks);
                if first_pr_frame {
                    let cross = s.pr_view.cross_axis_len(w, h);
                    s.pr_view
                        .set_initial_cross_zoom(cross, crate::scene::INITIAL_VISIBLE_KEYS);
                }
            }
            ViewMode::Arrangement => {
                // +1 = AR 列表末尾的"添加音轨"占位行，允许滚动到它。
                s.arr_view.clamp_scroll(w, h, total_ticks, num_tracks + 1)
            }
        }
        // 播放头 x 由 UI 侧 `scene::playhead_x()` 按当前光标/视口实时换算，
        // 不再在这里写到快照里（渲染是异步投递的，UI 读到的会慢一拍）。
        (
            s.view_mode,
            s.model.clone(),
            s.pr_view.clone(),
            s.arr_view.clone(),
            s.track_colors.clone(),
            s.track_visible.clone(),
            s.pr_track_visible.clone(),
            s.num_tracks,
            s.display_track,
            s.active_track,
            s.gray_other_tracks,
            s.document
                .as_ref()
                .map(|d| d.edit.selected.clone())
                .unwrap_or_default(),
            s.document
                .as_ref()
                .map(|d| d.edit.track_selected.clone())
                .unwrap_or_default(),
            s.model_revision,
            s.model_epoch,
            s.preview.clone(),
            (s.ghost_dx, s.ghost_dy),
            s.document
                .as_ref()
                .map(|d| (d.edit.playback.loop_enabled(), d.edit.playback.loop_range())),
            s.automation_panel.visible
                && s.automation_panel.target.is_none()
                && s.automation_panel.w >= 1.0
                && s.automation_panel.h >= 1.0,
        )
    };
    let (
        view_mode,
        model,
        pr_view,
        arr_view,
        track_colors,
        track_visible,
        pr_track_visible,
        num_tracks,
        display_track,
        active_track,
        gray_other_tracks,
        selection,
        track_selected,
        revision,
        model_epoch,
        preview,
        preview_offset,
        loop_state,
        need_velocity_summary,
    ) = snapshot;

    // 循环区间跟着文档走；每帧只在变化时下发，引擎重建后由 sync_loop 补发。
    if let Some((enabled, (start, end))) = loop_state {
        crate::audio::sync_loop(enabled, start, end);
    }

    // 文档切换：旧摘要不能用于新文档，先清空再预热。
    if model_epoch != t.last_model_epoch {
        t.last_model_epoch = model_epoch;
        t.renderer.clear_velocity_summary();
    }

    // 力度条只在 PR/AM 使用；AR 不预热，避免每次编辑都在后台做 8 遍全曲扫描。
    // load 完成后的 PR 首帧即开始构建，首次打开 AM 时通常已经就绪。
    if view_mode == ViewMode::Pianoroll
        && need_velocity_summary
        && let Some(model) = model.as_ref()
    {
        let visible = effective_visible(&pr_track_visible, display_track);
        let tv_hash = yinhe_wgpu::hash_bools(&visible);
        let ppu = pr_view.base.pixels_per_tick;
        let (tick_lo, tick_hi) = pr_view.visible_tick_range(w);
        let tick_lo = tick_lo.max(0.0).floor().min(f64::from(u32::MAX)) as u32;
        let tick_hi = tick_hi.max(0.0).ceil().min(f64::from(u32::MAX)) as u32;
        let tick_hi = tick_hi.max(tick_lo.saturating_add(1));
        if let Some(window) = yinhe_wgpu::VelocitySummary::view_window(ppu, tick_lo, tick_hi) {
            let data_key = revision ^ tv_hash.rotate_left(32);
            let vs_key = data_key ^ window.cache_key().rotate_left(17);
            t.renderer.poll_velocity_summary(
                Some(model),
                &visible,
                vs_key,
                data_key,
                ppu,
                tick_lo,
                tick_hi,
            );
        }
        // 把当前摘要按文档/可见性基键发布给 Dart；缩放换档/换页期间旧摘要
        // 仍可由 Dart 按覆盖范围兜底，新摘要完成后替换同一键，不闪空。
        match t.renderer.velocity_summary() {
            Some(summary) => {
                crate::velocity_cache::publish(revision ^ tv_hash.rotate_left(32), summary)
            }
            None => crate::velocity_cache::clear(),
        }
    } else if t.renderer.velocity_summary().is_some() {
        // AM 收起或非力度面板：不构建/保留力度摘要。
        t.renderer.clear_velocity_summary();
        crate::velocity_cache::clear();
    }

    // ── 取帧纹理 ──
    let Some(frame) = t.sink.acquire(gpu) else {
        return;
    };
    let target_view = frame.view.clone();
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("yinhe_flutter_frame"),
        });

    if let Some(model) = &model {
        match view_mode {
            ViewMode::Pianoroll => upload_pianoroll(
                t,
                model,
                &pr_view,
                &track_colors,
                &pr_track_visible,
                display_track,
                active_track,
                gray_other_tracks,
                &selection,
                &track_selected,
                model_epoch,
                w,
                h,
                &preview,
                preview_offset,
            ),
            ViewMode::Arrangement => upload_arrangement(
                t,
                model,
                &arr_view,
                &track_colors,
                &track_visible,
                // AR 不参与 PR 的「显示轨道」过滤：始终按 AR 自身显隐绘制。
                None,
                num_tracks,
                revision,
                model_epoch,
                w,
                h,
                &preview,
                preview_offset,
            ),
        }
        t.renderer.draw(&mut encoder, &target_view, fw, fh);
    } else {
        // 无文档：透明清屏（画布底色由 Flutter 侧绘制）。
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("yinhe_flutter_clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target_view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 240.0 / 255.0,
                        g: 240.0 / 255.0,
                        b: 244.0 / 255.0,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }

    gpu.queue.submit([encoder.finish()]);
    t.sink.present(gpu, frame);

    // ── FPS 统计（每秒一条）──
    t.frames += 1;
    if t.fps_start.elapsed() >= Duration::from_secs(1) {
        log::info!("画布 FPS: {}（{}x{}）", t.frames, fw, fh);
        t.frames = 0;
        t.fps_start = Instant::now();
    }
}
