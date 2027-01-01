//! Generic wgpu renderer for instanced rectangle drawing.
//!
//! Manages three pipelines sharing one uniform buffer:
//!   - **decor pipeline** (32B `DrawInstance`, `vs_main`): decor, grid, keyboard, cursor
//!   - **curve pipeline** (32B `CurveInstance`, `vs_main_curve`): automation SDF lines/curves
//!   - **note pipeline** (12B `NoteInstance`, `vs_main_note_direct`): PR notes, AR notes, ghost notes
//!
//! With GPU compute cull enabled, notes are uploaded once to a persistent
//! buffer and culled on the GPU each frame instead of rebuilt on the CPU.
//!
//! Layers are stored in z-order; `draw` switches pipelines as needed when
//! traversing layers.

use std::sync::Arc;

use wgpu::*;

use yinhe_types::KEY_COUNT;

use crate::automation::{
    AutomationCurveInput, AutomationCurveManager, AutomationCurvePlan, AutomationCurveUpdate,
    AutomationCurveWake, AutomationCurveWindow, VelocityRequest, VelocitySnapshot,
    VelocitySummaryManager, VelocityViewWindow,
};
use crate::cull::{CullState, KeyChunkRange, ProgressiveLayer, ProgressivePhase, ProgressiveWork};
use crate::gpu_timer::{GpuPassTimer, GpuTimingPoll, TS_RENDER_BEGIN, TS_RENDER_END};
use crate::layer::{AnyLayer, LayerKind, LayerSlot};
use crate::pipeline::RenderPipelineState;
use crate::resource::{TrackedBuffer, TrackedTexture};
use crate::vertex::{
    CurveInstance, DrawInstance, NoteInstance, SelectionUniform, Uniforms, VelocityBarInstance,
    VelocityGhostInstance,
};

/// Per-frame timing breakdown returned by `prepare`.
#[derive(Clone, Copy, Debug, Default)]
pub struct PrepareTimings {
    /// Time spent in the user-supplied `build` closure.
    pub build_static: std::time::Duration,
    /// Total instances uploaded.
    pub instance_count: usize,
}

/// 基准/诊断：经过 `InstanceRenderer` 的累计实际上传统计（对应 queue.write_buffer）。
/// 只统计 API 提交的字节/次数，不含驱动内部 staging/拷贝。
pub use crate::cull::{GpuEditStats, IncrementalKeyEdit};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuUploadStats {
    pub note_bytes: u64,
    pub note_calls: u32,
    pub summary_bytes: u64,
    pub summary_calls: u32,
    /// cull dispatch args（KEY_COUNT*64*4 = 64 KiB/次）等控制缓冲写入。
    pub args_bytes: u64,
    pub args_calls: u32,
    pub mask_bytes: u64,
    pub mask_calls: u32,
    pub uniform_bytes: u64,
    pub uniform_calls: u32,
    /// 增量编辑在 GPU 内搬移（buffer→buffer 拷贝）的字节/命令次数。
    pub copy_bytes: u64,
    pub copy_calls: u32,
}

impl GpuUploadStats {
    pub fn total_bytes(&self) -> u64 {
        self.note_bytes
            + self.summary_bytes
            + self.args_bytes
            + self.mask_bytes
            + self.uniform_bytes
    }
}

/// D 架构（局部候选工作区）诊断：分配次数、当前常驻/峰值字节、在途槽位与最近槽位字节。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CullWorkspaceStats {
    pub allocations: u32,
    pub resident_bytes: u64,
    pub peak_bytes: u64,
    pub in_flight_slots: u32,
    pub last_slot_bytes: u64,
}

/// 即时叠加层绘制快照：由 `InstanceRenderer::prepare_immediate_note_overlay`
/// 生成，可在任意无深度附件的颜色 pass（如 egui 最终合成）中调用 `paint`。
#[derive(Clone)]
pub struct ImmediateNoteOverlay {
    pipeline: RenderPipeline,
    bind_group: BindGroup,
    index_buffer: Buffer,
    chunks: Vec<(Buffer, u32)>,
}

impl ImmediateNoteOverlay {
    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    /// 调用方负责设置 viewport/scissor（与上传时 `viewport_px` 对应）。
    pub fn paint(&self, pass: &mut RenderPass<'_>) {
        if self.chunks.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_index_buffer(self.index_buffer.slice(..), IndexFormat::Uint32);
        for (buffer, count) in &self.chunks {
            pass.set_vertex_buffer(0, buffer.slice(..));
            pass.draw_indexed(0..6, 0, 0..*count);
        }
    }
}

/// 单纹理局部矩形渐进批次（一次提交可包含多个任务共用同一目标纹理）。
#[derive(Clone)]
pub struct ProgressiveRectBatch {
    pub rect: (u32, u32, u32, u32),
    pub clear_rect: bool,
    pub uniforms: Uniforms,
    pub layer: ProgressiveLayer,
    pub segments: Vec<KeyChunkRange>,
    pub phase: ProgressivePhase,
    pub finish: bool,
}

/// 当前 GPU 力度实例层覆盖语义：数据身份 + 真实 tick 范围。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VelocityGeometry {
    pub data_identity: u64,
    pub tick_start: u32,
    pub tick_end: u32,
    /// true = 当前实例来自 Raw 世界坐标窗口（可滚动/缩放复用）；false = 摘要页。
    pub raw_window: bool,
}

impl VelocityGeometry {
    pub fn intersects(&self, tick_lo: u32, tick_hi: u32) -> bool {
        self.tick_end > tick_lo && self.tick_start < tick_hi
    }

    /// 实例覆盖的 tick 范围是否完整包含 `[tick_lo, tick_hi]`。
    pub fn covers(&self, tick_lo: u32, tick_hi: u32) -> bool {
        self.tick_start <= tick_lo && self.tick_end >= tick_hi
    }
}

pub struct InstanceRenderer {
    /// 当前目标纹理容量（物理尺寸）；None 时按绘制视口尺寸创建深度附件。
    target_capacity: Option<(u32, u32)>,
    device: Device,
    queue: Queue,
    render: RenderPipelineState,
    cached_uniforms: Option<Uniforms>,
    cached_track_colors: Option<Vec<[f32; 4]>>,
    cached_track_offsets: Option<Vec<f32>>,
    cached_row_heights: Option<Vec<f32>>,
    cached_selection: Option<SelectionUniform>,
    /// 排除表上传去重缓存（内容指纹 + 表长）；命中时不再逐项比较整表。
    cached_exclude: Option<(u64, usize)>,
    layers: Vec<AnyLayer>,
    /// PR 桌面即时叠加层实例（Ghost/擦除/悬停）；按需分配，不进入底图纹理。
    immediate_notes: Option<LayerSlot<NoteInstance>>,
    /// AM 即时力度预览实例槽（独立于底图力度层与 PR 音符 Ghost）。
    immediate_velocities: Option<LayerSlot<VelocityGhostInstance>>,
    cached_immediate_uniforms: Option<Uniforms>,
    pub(crate) cull: CullState,
    /// 渐进批次 GPU 时间戳计时器（设备支持 TIMESTAMP_QUERY 时启用）。
    gpu_timer: Option<GpuPassTimer>,
    /// 最近一帧 PR 音符走的层：`Some(block_ticks)` = LOD 摘要档，
    /// `None` = 原始音符层（供状态栏显示当前 LOD 档位）。
    last_lod_block: Option<u32>,
    /// 是否启用 LOD 摘要（设置项）。false 时始终走原始音符层。
    lod_enabled: bool,
    /// PR 音名标签图集是否已由 UI 层上传（移动端保持 false）。
    note_label_atlas_ready: bool,
    /// AM 力度摘要生命周期（当前快照、世代、后台任务）。
    velocity_summary: VelocitySummaryManager,
    /// 世界坐标自动化曲线快照/分页预取（单个在途后台构建）。
    automation_curves: AutomationCurveManager,
    /// 上一次 AM 力度层使用的选择指纹（选区变化时触发重画，不重建实例）。
    velocity_selection_hash: u64,
    /// 当前 Layer 0 力度实例覆盖的数据身份与 tick 范围。
    velocity_layer_geometry: Option<VelocityGeometry>,
    /// 全量流式上传上一批提交是否仍在 GPU 执行；下一批提交前再等待，
    /// 让 GPU 拷贝与主线程写入下一批重叠，同时限制在途批次。
    cull_stream_flush_inflight: bool,
    upload_stats: GpuUploadStats,
    last_draw_calls: u32,
    last_draw_entries: u32,
    /// 最近一次提交是否已启动 GPU 时间戳查询（用于上层按提交粒度反馈预算）。
    last_submit_gpu_timed: bool,
    /// 单提交多任务局部批次的 command staging（复用扩容，不承载画布图像）。
    progressive_staging: Option<TrackedBuffer>,
    /// PR 离屏目标配套深度缓冲：不透明音符按绘制顺序写深度，GPU 早期深度
    /// 测试剔除被后续音符完全覆盖的片元，消除小 ppu 下的大量重叠填充。
    depth_texture: Option<TrackedTexture>,
    depth_view: Option<TextureView>,
    depth_size: (u32, u32),
}

/// Generates a typed `upload_*_layer` method for one layer variant.
/// Eliminates the 4× near-identical boilerplate that previously existed.
macro_rules! impl_upload_layer {
    ($method:ident, $kind:ident, $variant:ident, $T:ty) => {
        /// Upload a layer. Skips rebuild when `cache_key` matches the previous value.
        /// Pass `cache_key: 0` to force upload (always rebuilds).
        pub fn $method(
            &mut self,
            index: usize,
            cache_key: u64,
            build: impl FnOnce(&mut Vec<$T>),
        ) -> bool {
            self.ensure_layer(index, LayerKind::$kind);
            if let AnyLayer::$variant(slot) = &mut self.layers[index] {
                if cache_key == 0 {
                    slot.upload_force(&self.device, &self.queue, build);
                    true
                } else {
                    slot.upload(&self.device, &self.queue, cache_key, build)
                }
            } else {
                unreachable!()
            }
        }
    };
}

/// 设备能力开关（wgpu 没有暴露到 `Device` 上的 downlevel 标志）。
#[derive(Clone, Copy, Debug)]
pub struct GpuCaps {
    /// 支持间接绘制；iOS 模拟器等软件 GPU 不支持，强制走 CPU 回读。
    pub indirect_execution: bool,
}

impl Default for GpuCaps {
    fn default() -> Self {
        Self {
            indirect_execution: true,
        }
    }
}

impl InstanceRenderer {
    pub fn new(device: Device, queue: Queue, format: TextureFormat) -> Self {
        Self::new_with_caps(device, queue, format, GpuCaps::default())
    }

    pub fn new_with_caps(
        device: Device,
        queue: Queue,
        format: TextureFormat,
        caps: GpuCaps,
    ) -> Self {
        Self::new_with_caps_inner(device, queue, format, caps)
    }

    pub fn cull_workspace_stats(&self) -> CullWorkspaceStats {
        let (allocations, resident_bytes, peak_bytes, in_flight_slots, last_slot_bytes) =
            self.cull.workspace().stats();
        CullWorkspaceStats {
            allocations,
            resident_bytes,
            peak_bytes,
            in_flight_slots,
            last_slot_bytes,
        }
    }

    fn new_with_caps_inner(
        device: Device,
        queue: Queue,
        format: TextureFormat,
        caps: GpuCaps,
    ) -> Self {
        yinhe_memtrace::with_tag(yinhe_memtrace::AllocTag::Gpu, || {
            // 真机（Android 8+/arm64、鸿蒙 5+）都有 GLES 3.2 的 SSBO/compute；
            // 缺 storage buffer 的环境（如鸿蒙模拟器的 ANGLE/Metal 封顶 GLES 3.0）
            // 会在下面建 cull/渲染管线时失败，这里先给出明确原因。
            if device.limits().max_storage_buffers_per_shader_stage == 0 {
                log::error!(
                    "设备不支持 shader storage buffer（GLES < 3.1）：音符/自动化渲染不可用"
                );
            }
            let render_shader = device.create_shader_module(ShaderModuleDescriptor {
                label: Some("pianoroll_shader"),
                source: ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
            });

            // Cull 先建：note_pipeline 的 group 1 复用其 all_instances bind
            // group layout（顶点阶段经索引间接读 all_instances）。
            let mut cull = CullState::new_with_caps(&device, caps);
            let render = RenderPipelineState::new(
                &device,
                format,
                &render_shader,
                cull.all_bind_group_layout(),
            );
            cull.set_uniform_buffer(render.uniform_buffer.inner());
            let gpu_timer = GpuPassTimer::new(&device, &queue);

            Self {
                target_capacity: None,
                device,
                queue,
                render,
                cached_uniforms: None,
                cached_track_colors: None,
                cached_track_offsets: None,
                cached_row_heights: None,
                cached_selection: None,
                cached_exclude: None,
                layers: Vec::new(),
                immediate_notes: None,
                immediate_velocities: None,
                cached_immediate_uniforms: None,
                cull,
                gpu_timer,
                last_lod_block: None,
                lod_enabled: true,
                note_label_atlas_ready: false,
                velocity_summary: VelocitySummaryManager::new(),
                automation_curves: AutomationCurveManager::default(),
                velocity_layer_geometry: None,
                cull_stream_flush_inflight: false,
                velocity_selection_hash: 0,
                upload_stats: GpuUploadStats::default(),
                last_draw_calls: 0,
                last_draw_entries: 0,
                last_submit_gpu_timed: false,
                progressive_staging: None,
                depth_texture: None,
                depth_view: None,
                depth_size: (0, 0),
            }
        })
    }

    fn ensure_depth(&mut self, width: u32, height: u32) -> TextureView {
        let width = width.max(1);
        let height = height.max(1);
        if self.depth_size != (width, height) || self.depth_view.is_none() {
            let texture = TrackedTexture::new(
                &self.device,
                &TextureDescriptor {
                    label: Some("pianoroll_depth"),
                    size: Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: TextureFormat::Depth32Float,
                    usage: TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                },
            );
            let view = texture.create_view(&TextureViewDescriptor::default());
            self.depth_texture = Some(texture);
            self.depth_view = Some(view);
            self.depth_size = (width, height);
        }
        self.depth_view
            .as_ref()
            .expect("depth view initialized")
            .clone()
    }

    fn queue_submit<I: IntoIterator<Item = wgpu::CommandBuffer>>(&mut self, cmds: I) {
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("GPU::Submit");
        self.queue.submit(cmds);
    }

    /// Upload uniforms to the GPU.  Skips the write when the value is unchanged.
    pub fn upload_uniforms(&mut self, uniforms: Uniforms) {
        if crate::util::write_uniforms_if_changed(
            &self.queue,
            &self.render.uniform_buffer,
            &mut self.cached_uniforms,
            uniforms,
        ) {
            self.upload_stats.uniform_bytes += bytemuck::bytes_of(&uniforms).len() as u64;
            self.upload_stats.uniform_calls += 1;
        }
    }

    /// 为当前绘制目标尺寸写入带物理/逻辑比例的 uniforms 副本。
    ///
    /// `cached_uniforms` 继续保存调用方的逻辑 uniforms（供比较/查询），GPU
    /// buffer 则携带片元重建局部坐标所需的比例字段。
    fn scaled_uniforms(uniforms: &Uniforms, width: u32, height: u32) -> Uniforms {
        let mut u = *uniforms;
        if u.width > 0.0 && u.height > 0.0 && width > 0 && height > 0 {
            // 片元坐标(物理像素) → shader 逻辑坐标：逻辑/物理。
            u.viewport_scale_x = u.width / width as f32;
            u.viewport_scale_y = u.height / height as f32;
        }
        u
    }

    fn scaled_viewport_uniforms(
        &mut self,
        uniforms: &Uniforms,
        width: u32,
        height: u32,
    ) -> Uniforms {
        let u = Self::scaled_uniforms(uniforms, width, height);
        self.queue
            .write_buffer(&self.render.uniform_buffer, 0, bytemuck::bytes_of(&u));
        self.upload_stats.uniform_bytes += bytemuck::bytes_of(&u).len() as u64;
        self.upload_stats.uniform_calls += 1;
        u
    }

    /// 累计实际写入统计（基准/诊断）。调用方可取前后差值得到单帧写入。
    pub fn gpu_upload_stats(&self) -> GpuUploadStats {
        self.upload_stats
    }

    /// 上传即时叠加层（Ghost/擦除预览/力度悬停）并返回最终合成可绘制快照。
    ///
    /// 只写独立 uniforms 与即时实例缓冲，不改共享底图 uniforms/cull/纹理，
    /// 也不与后台渐进批次争用资源。空实例返回 `None`。
    pub fn prepare_immediate_note_overlay(
        &mut self,
        uniforms: &Uniforms,
        viewport_px: (u32, u32),
        viewport_origin_px: (u32, u32),
        build: impl FnOnce(&mut Vec<NoteInstance>),
    ) -> Option<ImmediateNoteOverlay> {
        Self::prepare_immediate_overlay(
            &self.device,
            &self.queue,
            &mut self.cached_immediate_uniforms,
            self.render.immediate_uniform_buffer.inner(),
            &mut self.immediate_notes,
            self.render.immediate_note_pipeline.clone(),
            &self.render.immediate_bind_group,
            self.render.index_buffer.inner(),
            *uniforms,
            viewport_px,
            viewport_origin_px,
            build,
        )
    }

    /// 准备 AM 力度拖动预览的即时叠加层：复用即时 uniforms/bind group 与
    /// 共享 index buffer，使用力度专属 shader/pipeline；不影响基础力度层。
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_immediate_velocity_overlay(
        &mut self,
        panel: &yinhe_types::AutomationPanelView,
        width: u32,
        height: u32,
        min_border_width: f32,
        velocity_marker_radius: f32,
        viewport_px: (u32, u32),
        viewport_origin_px: (u32, u32),
        build: impl FnOnce(&mut Vec<VelocityGhostInstance>),
    ) -> Option<ImmediateNoteOverlay> {
        let uniforms = crate::automation::automation_panel_uniforms(
            panel,
            width,
            height,
            min_border_width,
            velocity_marker_radius,
            127.0,
        );
        Self::prepare_immediate_overlay(
            &self.device,
            &self.queue,
            &mut self.cached_immediate_uniforms,
            self.render.immediate_uniform_buffer.inner(),
            &mut self.immediate_velocities,
            self.render.immediate_velocity_pipeline.clone(),
            &self.render.immediate_bind_group,
            self.render.index_buffer.inner(),
            uniforms,
            viewport_px,
            viewport_origin_px,
            build,
        )
    }

    /// 即时叠加层唯一资源路径：缩放视口 uniforms、写入独立即时缓冲、
    /// 上传实例槽并封装最终合成快照。PR 与 AM 只提供各自的 uniforms/
    /// pipeline/实例槽，不再各自维护视口换算与资源绑定。
    #[allow(clippy::too_many_arguments)]
    fn prepare_immediate_overlay<T: bytemuck::Pod>(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        cached_immediate_uniforms: &mut Option<Uniforms>,
        immediate_uniform_buffer: &wgpu::Buffer,
        slot: &mut Option<LayerSlot<T>>,
        pipeline: wgpu::RenderPipeline,
        bind_group: &wgpu::BindGroup,
        index_buffer: &wgpu::Buffer,
        uniforms: Uniforms,
        viewport_px: (u32, u32),
        viewport_origin_px: (u32, u32),
        build: impl FnOnce(&mut Vec<T>),
    ) -> Option<ImmediateNoteOverlay> {
        let mut scaled =
            Self::scaled_uniforms(&uniforms, viewport_px.0.max(1), viewport_px.1.max(1));
        scaled.viewport_origin_x = viewport_origin_px.0 as f32;
        scaled.viewport_origin_y = viewport_origin_px.1 as f32;
        crate::util::write_uniforms_if_changed(
            queue,
            immediate_uniform_buffer,
            cached_immediate_uniforms,
            scaled,
        );
        let slot = slot.get_or_insert_with(|| LayerSlot::new(device));
        slot.upload_force(device, queue, build);
        let chunks = slot.draw_chunks();
        if chunks.is_empty() {
            return None;
        }
        Some(ImmediateNoteOverlay {
            pipeline,
            bind_group: bind_group.clone(),
            index_buffer: index_buffer.clone(),
            chunks,
        })
    }

    /// 最近一次 AM 即时力度预览写入统计。
    pub fn immediate_velocity_upload_stats(&self) -> Option<crate::layer::LayerUploadStats> {
        self.immediate_velocities
            .as_ref()
            .map(LayerSlot::upload_stats)
    }

    /// 最近一次即时叠加层顶点写入统计（供交互基准衡量 Ghost 上传量）。
    pub fn immediate_overlay_upload_stats(&self) -> Option<crate::layer::LayerUploadStats> {
        self.immediate_notes.as_ref().map(LayerSlot::upload_stats)
    }

    /// 力度层最近一次上传的实例/字节统计（缓存命中时统计归零）。
    pub fn velocity_layer_upload_stats(
        &self,
        index: usize,
    ) -> Option<crate::layer::LayerUploadStats> {
        match self.layers.get(index)? {
            AnyLayer::Velocity(slot) => Some(slot.upload_stats()),
            _ => None,
        }
    }

    /// 最近一次上传的 uniforms。
    pub fn current_uniforms(&self) -> Option<Uniforms> {
        self.cached_uniforms
    }

    pub fn last_draw_calls(&self) -> u32 {
        self.last_draw_calls
    }

    /// 间接绘制条目数（multi_draw 内的 chunk 数之和）；非间接路径等于 draw calls。
    pub fn last_draw_entries(&self) -> u32 {
        self.last_draw_entries
    }

    /// 上传 PR 音名标签图集（R8 覆盖率 + 每 key 度量）。
    ///
    /// 由桌面 UI 用 egui 字体栈栅格化后调用；图集只在启动/DPR 变化时重建，
    /// 之后每帧只采样。移动端不调用，保留 1×1 占位 + uniform 关闭。
    pub fn upload_note_label_atlas(&mut self, atlas: &crate::NoteLabelAtlas) -> bool {
        if !atlas.is_valid() {
            return false;
        }
        let texture = crate::resource::TrackedTexture::new(
            &self.device,
            &TextureDescriptor {
                label: Some("note_label_atlas"),
                size: Extent3d {
                    width: atlas.width,
                    height: atlas.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::R8Unorm,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                view_formats: &[],
            },
        );
        let row = atlas.width as usize;
        let align = COPY_BYTES_PER_ROW_ALIGNMENT as usize;
        let padded_row = row.div_ceil(align) * align;
        let mut padded = vec![0u8; padded_row * atlas.height as usize];
        for y in 0..atlas.height as usize {
            padded[y * padded_row..y * padded_row + row]
                .copy_from_slice(&atlas.coverage[y * row..(y + 1) * row]);
        }
        self.queue.write_texture(
            TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            &padded,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row as u32),
                rows_per_image: Some(atlas.height),
            },
            Extent3d {
                width: atlas.width,
                height: atlas.height,
                depth_or_array_layers: 1,
            },
        );
        let view = texture.create_view(&TextureViewDescriptor::default());
        self.queue.write_buffer(
            &self.render.label_metrics_buffer,
            0,
            bytemuck::cast_slice(&atlas.metrics),
        );
        self.render.label_atlas = texture;
        self.render.label_atlas_view = view;
        self.render.rebuild_bind_group(&self.device);
        self.note_label_atlas_ready = true;
        true
    }

    /// PR 音名标签图集是否已上传（未上传时 `Uniforms::note_label_enabled`
    /// 保持 0，不采样占位纹理）。
    pub fn has_note_label_atlas(&self) -> bool {
        self.note_label_atlas_ready
    }

    /// Upload track colors to the GPU.  Skips the write when the value is unchanged.
    ///
    /// 颜色以 sRGB 分量传入（调色板/主题即显示值）；写入 sRGB 附着时的
    /// sRGB→线性转换由着色器按 pipeline override `SRGB_TARGET` 统一完成。
    pub fn upload_track_colors(&mut self, colors: &[[f32; 4]]) {
        self.ensure_track_colors_capacity(colors.len());
        if self.cached_track_colors.as_deref() != Some(colors) {
            let bytes = bytemuck::cast_slice(colors);
            self.queue
                .write_buffer(&self.render.track_colors_buffer, 0, bytes);
            self.cached_track_colors = Some(colors.to_vec());
        }
    }

    /// Grow the track_colors storage buffer when `count` exceeds current capacity.
    /// Recreates the buffer + bind group (cheap, happens only when track count grows).
    fn ensure_track_colors_capacity(&mut self, count: usize) {
        if count <= self.render.track_colors_capacity as usize {
            return;
        }
        let new_capacity = count.max(1) as u32;
        let new_size = new_capacity as u64 * 16;
        let new_buffer = TrackedBuffer::new(
            &self.device,
            &BufferDescriptor {
                label: Some("track_colors"),
                size: new_size,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        );
        // 旧 buffer 随赋值 drop 自动 sub_gpu_resource（旧代码漏 sub，统计会漂移）。
        self.render.track_colors_buffer = new_buffer;
        self.render.track_colors_capacity = new_capacity;
        // Recreate bind group with the new buffer.
        self.render.rebuild_bind_group(&self.device);
        // Invalidate cache to force re-upload with the new buffer.
        self.cached_track_colors = None;
    }

    /// Upload AR 每轨主行 y 偏移表（音乐坐标像素）。Skips the write when unchanged.
    pub fn upload_track_offsets(&mut self, offsets: &[f32]) {
        self.ensure_track_offsets_capacity(offsets.len());
        if self.cached_track_offsets.as_deref() != Some(offsets) {
            let bytes = bytemuck::cast_slice(offsets);
            self.queue
                .write_buffer(&self.render.track_offsets_buffer, 0, bytes);
            self.cached_track_offsets = Some(offsets.to_vec());
        }
    }

    /// Grow the track_offsets storage buffer when count exceeds current capacity.
    /// Recreates the buffer + bind group（与 track_colors 同一模式）。
    fn ensure_track_offsets_capacity(&mut self, count: usize) {
        if count <= self.render.track_offsets_capacity as usize {
            return;
        }
        let new_capacity = count.max(4) as u32;
        let new_size = new_capacity as u64 * 4;
        let new_buffer = TrackedBuffer::new(
            &self.device,
            &BufferDescriptor {
                label: Some("track_offsets"),
                size: new_size,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        );
        // 旧 buffer 随赋值 drop 自动 sub_gpu_resource（同上，修复统计泄漏）。
        self.render.track_offsets_buffer = new_buffer;
        self.render.track_offsets_capacity = new_capacity;
        // Recreate bind group with the new buffer.
        self.render.rebuild_bind_group(&self.device);
        // Invalidate cache to force re-upload with the new buffer.
        self.cached_track_offsets = None;
    }

    /// Upload AR 每行行高表（通道 AR 的展开合并行变窄依赖它）。Skips the write when unchanged.
    pub fn upload_row_heights(&mut self, heights: &[f32]) {
        self.ensure_row_heights_capacity(heights.len());
        if self.cached_row_heights.as_deref() != Some(heights) {
            let bytes = bytemuck::cast_slice(heights);
            self.queue
                .write_buffer(&self.render.row_heights_buffer, 0, bytes);
            self.cached_row_heights = Some(heights.to_vec());
        }
    }

    /// 上传等值行高表（AR 全宽轨道行）：缓存命中时不分配数组也不写缓冲。
    pub fn upload_uniform_row_heights(&mut self, count: usize, height: f32) {
        if count == 0 {
            return;
        }
        if self
            .cached_row_heights
            .as_ref()
            .is_some_and(|c| c.len() == count && c.iter().all(|&v| v == height))
        {
            return;
        }
        let heights = vec![height; count];
        self.upload_row_heights(&heights);
    }

    /// Grow the row_heights storage buffer when count exceeds current capacity.
    fn ensure_row_heights_capacity(&mut self, count: usize) {
        if count <= self.render.row_heights_capacity as usize {
            return;
        }
        let new_capacity = count.max(4) as u32;
        let new_size = new_capacity as u64 * 4;
        let new_buffer = TrackedBuffer::new(
            &self.device,
            &BufferDescriptor {
                label: Some("row_heights"),
                size: new_size,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        );
        self.render.row_heights_buffer = new_buffer;
        self.render.row_heights_capacity = new_capacity;
        self.render.rebuild_bind_group(&self.device);
        self.cached_row_heights = None;
    }

    /// Upload selection rects to the GPU.  Skips the write when the value is unchanged.
    /// 上传选中高亮排除表（成员态「矩形内非成员」键）。空表 = 禁用（mask=0
    /// 由 uniforms 传入）。容量不足时扩容并重建 bind group。
    /// 返回本次是否真正更新了 GPU 表（调用方据此判断是否需要重画选区相关层）。
    pub fn upload_selection_exclude(&mut self, table: &[[u32; 2]]) -> bool {
        let signature = yinhe_core::exclude_table_signature(table);
        self.upload_selection_exclude_hashed(table, signature)
    }

    /// 同 `upload_selection_exclude`，使用调用方缓存的内容指纹避免逐帧重算；
    /// 指纹与表长命中时跳过全部 CPU 比较与 GPU 写入。返回是否发生更新。
    pub fn upload_selection_exclude_hashed(&mut self, table: &[[u32; 2]], signature: u64) -> bool {
        if self.cached_exclude == Some((signature, table.len())) {
            return false;
        }
        let need = table.len().max(1) as u32;
        if need > self.render.exclude_capacity {
            let cap = need.next_power_of_two().max(16);
            self.render.exclude_buffer = TrackedBuffer::new(
                &self.device,
                &BufferDescriptor {
                    label: Some("selection_exclude"),
                    size: (cap as u64) * 8,
                    usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
            );
            self.render.exclude_capacity = cap;
            self.render.rebuild_bind_group(&self.device);
            // 新 bind group 指向新 buffer，必须强制重写内容（即使指纹碰巧相同）。
            self.cached_exclude = None;
        }
        if !table.is_empty() {
            self.queue
                .write_buffer(&self.render.exclude_buffer, 0, bytemuck::cast_slice(table));
        }
        self.cached_exclude = Some((signature, table.len()));
        true
    }

    pub fn upload_selection(&mut self, sel: &SelectionUniform) {
        if self.cached_selection.as_ref() != Some(sel) {
            self.queue
                .write_buffer(&self.render.selection_buffer, 0, bytemuck::bytes_of(sel));
            self.cached_selection = Some(*sel);
        }
    }

    /// Ensure at least `count` decor layers exist (pushing empty ones as needed).
    /// Layers created here are decor by default; call `upload_note_layer` to
    /// upgrade a layer to the note pipeline.
    pub fn ensure_layers(&mut self, count: usize) {
        while self.layers.len() < count {
            self.layers
                .push(AnyLayer::new(&self.device, LayerKind::Decor));
        }
    }

    /// Ensure layer `index` exists with the given kind.  If the layer already
    /// exists with a different kind, it is replaced (buffer is recreated).
    fn ensure_layer(&mut self, index: usize, kind: LayerKind) {
        while self.layers.len() <= index {
            self.layers
                .push(AnyLayer::new(&self.device, LayerKind::Decor));
        }
        if self.layers[index].kind() != kind {
            self.layers[index] = AnyLayer::new(&self.device, kind);
        }
    }

    /// 上传 CPU 构建的完整实例数组（所有权移交；key 相同则跳过）。
    /// 桌面渲染线程和基准共用；返回实际写入统计可用 `note_layer_upload_stats` 查询。
    pub fn upload_owned_notes(&mut self, index: usize, key: u64, notes: Vec<NoteInstance>) -> bool {
        self.ensure_layer(index, LayerKind::Note);
        if let AnyLayer::Note(slot) = &mut self.layers[index] {
            slot.upload_owned(&self.device, &self.queue, key, notes)
        } else {
            false
        }
    }

    /// 借出指定音符层当前 CPU 实例快照（与 GPU 内容一致），供局部层更新。
    pub fn note_layer_instances(&self, index: usize) -> Option<&[NoteInstance]> {
        match self.layers.get(index)? {
            AnyLayer::Note(slot) => Some(slot.instances()),
            _ => None,
        }
    }

    /// 查询指定音符层当前内容对应的缓存键；层尚未建立或不是 Note 层返回 None。
    pub fn note_layer_cache_key(&self, index: usize) -> Option<u64> {
        match self.layers.get(index)? {
            AnyLayer::Note(slot) => Some(slot.cache_key()),
            _ => None,
        }
    }

    /// 最近一次 `Note` 图层上传的实际差分写入统计（实例数/准备字节/write_buffer 字节和次数）。
    pub fn note_layer_upload_stats(&self, index: usize) -> Option<crate::layer::LayerUploadStats> {
        match self.layers.get(index)? {
            AnyLayer::Note(slot) => Some(slot.upload_stats()),
            _ => None,
        }
    }

    /// Curve/CurveOverlay 图层最近一次上传统计（AM 观测/基准）。
    pub fn curve_layer_upload_stats(&self, index: usize) -> Option<crate::layer::LayerUploadStats> {
        match self.layers.get(index)? {
            AnyLayer::Curve(slot) | AnyLayer::CurveOverlay(slot) => Some(slot.upload_stats()),
            _ => None,
        }
    }

    /// Curve/CurveOverlay 图层当前实例数（缓存命中时仍可读取）。非曲线层返回 0。
    pub fn curve_layer_instance_count(&self, index: usize) -> usize {
        match self.layers.get(index) {
            Some(AnyLayer::Curve(slot)) | Some(AnyLayer::CurveOverlay(slot)) => {
                slot.instance_count()
            }
            _ => 0,
        }
    }

    impl_upload_layer!(upload_note_layer, Note, Note, NoteInstance);
    impl_upload_layer!(upload_decor_layer, Decor, Decor, DrawInstance);
    impl_upload_layer!(upload_curve_layer, Curve, Curve, CurveInstance);
    impl_upload_layer!(
        upload_curve_overlay_layer,
        CurveOverlay,
        CurveOverlay,
        CurveInstance
    );
    impl_upload_layer!(
        upload_velocity_layer,
        Velocity,
        Velocity,
        VelocityBarInstance
    );

    /// Upload the per-track visibility bitmask to the cull shader.
    /// Call whenever `track_visible` changes; the shader immediately stops
    /// emitting hidden tracks' notes even from stale (pre-rebuild) buffers.
    pub fn upload_track_mask(&mut self, track_visible: &[bool]) {
        self.cull.upload_track_mask(&self.queue, track_visible);
        self.upload_stats.mask_bytes +=
            (crate::vertex::MAX_TRACKS / 32 * std::mem::size_of::<u32>()) as u64;
        self.upload_stats.mask_calls += 1;
    }

    /// Upload the per-track selection bitmask (selected tracks drawn on top).
    /// Safe to call every frame: no-op when the selection set is unchanged.
    pub fn upload_track_selected(&mut self, track_selected: &std::collections::HashSet<u16>) {
        if self.cull.upload_track_selected(&self.queue, track_selected) {
            self.upload_stats.mask_bytes +=
                (crate::vertex::MAX_TRACKS / 32 * std::mem::size_of::<u32>()) as u64;
            self.upload_stats.mask_calls += 1;
        }
    }

    /// 同步原始层的局部轨道过滤表（None = 全轨模式）。局部模式下 raw
    /// 上传同时记录 CPU shadow，供编辑/隐藏增量直接二分定位。
    pub fn set_raw_track_filter(&mut self, filter: Option<&[bool]>) {
        self.cull.set_raw_track_filter(filter);
    }

    /// 增量应用一批按 key 合并的音符变化（原始层分段替换 + 全部摘要档段级更新）。
    ///
    /// 调用方需保证 GPU cull 已就绪且 hidden_notes 为空；旧隐藏清空并与编辑
    /// 同帧到达时，`old_hidden_ids` 提供旧摘要未包含的隐藏音符 id。失败返回
    /// false，调用方应回退全量上传。成功时按 `revisions` 更新受影响 key 的已上传修订。
    pub fn try_incremental_edit_upload(
        &mut self,
        midi_src: &dyn yinhe_types::NoteSource,
        track_visible: &[bool],
        edits: &[IncrementalKeyEdit],
        revisions: &[u64; KEY_COUNT],
        old_hidden_ids: Option<&std::collections::HashSet<u32>>,
    ) -> bool {
        if !self.cull.is_ready() {
            return false;
        }
        let Some(stats) = self.cull.apply_note_edits(
            &self.device,
            &self.queue,
            &self.render.uniform_buffer,
            midi_src,
            track_visible,
            edits,
            old_hidden_ids,
        ) else {
            return false;
        };
        self.upload_stats.note_bytes += stats.note_write_bytes;
        self.upload_stats.note_calls += stats.note_write_calls;
        self.upload_stats.summary_bytes += stats.summary_write_bytes;
        self.upload_stats.summary_calls += stats.summary_write_calls;
        self.upload_stats.copy_bytes += stats.note_copy_bytes + stats.summary_copy_bytes;
        self.upload_stats.copy_calls += stats.note_copy_calls + stats.summary_copy_calls;
        for edit in edits {
            self.cull
                .set_uploaded_key_revision(edit.key, revisions[edit.key as usize]);
        }
        true
    }

    /// 仅隐藏位变化的局部原始层更新（不重建整 key 缓冲）。
    /// 返回 false 表示前置条件不满足，调用方应回退整键重建。
    pub fn try_incremental_hidden_upload(
        &mut self,
        midi_src: &dyn yinhe_types::NoteSource,
        toggles: &[(u8, yinhe_types::Note, bool)],
    ) -> bool {
        if !self.cull.is_ready() || toggles.is_empty() {
            return false;
        }
        let Some(stats) = self.cull.apply_hidden_toggles(
            &self.device,
            &self.queue,
            &self.render.uniform_buffer,
            midi_src,
            toggles,
        ) else {
            return false;
        };
        self.upload_stats.note_bytes += stats.note_write_bytes;
        self.upload_stats.note_calls += stats.note_write_calls;
        self.upload_stats.copy_bytes += stats.note_copy_bytes;
        self.upload_stats.copy_calls += stats.note_copy_calls;
        true
    }

    /// Incrementally upload a single key's notes. Grows the key's buffer and
    /// recreates its bind group on demand, so this handles count changes too.
    ///
    /// 该 key 此前为空（buffer 已释放）时也直接新建 buffer 上传：切轨重建
    /// 会先清空「主轨无音符」的 key，返回时若因无 buffer 拒绝增量，会导致
    /// 这些 key 永久缺失（「从下向上隐去」）。
    /// 返回 false 仅表示真错误（如显存预算失败），调用方应回退全量。
    pub fn try_incremental_key_upload(
        &mut self,
        key: u8,
        notes: &[NoteInstance],
        revision: u64,
    ) -> bool {
        if let Err(e) = self.cull.upload_one_key(
            &self.device,
            &self.queue,
            &self.render.uniform_buffer,
            key,
            notes,
        ) {
            tracing::error!("[cull] 单 key 上传失败（显存预算不足，已降级跳过）：{e}");
            return false;
        }
        if !notes.is_empty() {
            self.upload_stats.note_bytes +=
                notes.len() as u64 * std::mem::size_of::<NoteInstance>() as u64;
            self.upload_stats.note_calls += 1;
        }
        self.cull.set_uploaded_key_revision(key, revision);
        true
    }

    /// Get the uploaded key revisions for comparison with model.
    pub fn uploaded_key_revisions(&self) -> &[u64; KEY_COUNT] {
        self.cull.uploaded_key_revisions()
    }

    /// Incrementally upload one key's summary for one level (after an edit).
    /// Returns false when the level was never uploaded (caller falls back to a
    /// full summary upload).
    pub fn try_incremental_summary_key(
        &mut self,
        level: usize,
        key: u8,
        notes: &[NoteInstance],
    ) -> bool {
        let ok = self.cull.upload_summary_key(
            &self.device,
            &self.queue,
            &self.render.uniform_buffer,
            level,
            key,
            notes,
        );
        if ok && !notes.is_empty() {
            self.upload_stats.summary_bytes +=
                notes.len() as u64 * std::mem::size_of::<NoteInstance>() as u64;
            self.upload_stats.summary_calls += 1;
        }
        ok
    }

    /// Whether any LOD summary level is uploaded.
    pub fn summary_ready(&self) -> bool {
        self.cull.summary_ready()
    }

    /// Whether a specific LOD summary level is uploaded.
    pub fn summary_level_ready(&self, level: usize) -> bool {
        self.cull.summary_level_ready(level)
    }

    /// 开始一次按 key 流式上传：先释放旧原始/摘要资源，避免新旧两份并存。
    /// 只清理 cull 层，保留力度摘要/自动化曲线等非 cull 状态。
    pub fn begin_streaming_cull_upload(&mut self) {
        if self.cull_stream_flush_inflight {
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
            self.cull_stream_flush_inflight = false;
        }
        self.clear_cull_only();
    }

    /// 流式上传单 key 原始音符（保留全部轨道，仅过滤 hidden）。返回 false 表示失败。
    pub fn stream_upload_key_raw(
        &mut self,
        key: u8,
        notes: &[NoteInstance],
        revision: u64,
    ) -> bool {
        let ok = match self.cull.upload_one_key(
            &self.device,
            &self.queue,
            &self.render.uniform_buffer,
            key,
            notes,
        ) {
            Ok(()) => true,
            Err(e) => {
                tracing::error!("[cull] 流式上传 key {key} 失败（显存预算不足）：{e}");
                false
            }
        };
        if ok {
            if !notes.is_empty() {
                self.upload_stats.note_bytes +=
                    notes.len() as u64 * std::mem::size_of::<NoteInstance>() as u64;
                self.upload_stats.note_calls += 1;
            }
            self.cull.set_uploaded_key_revision(key, revision);
        }
        ok
    }

    /// 流式上传单 key 单档摘要（首 key 也能建立该档资源）。返回 false 表示失败。
    pub fn stream_upload_key_summary(
        &mut self,
        level: usize,
        key: u8,
        notes: &[NoteInstance],
    ) -> bool {
        let ok = self.cull.upload_summary_key_initial(
            &self.device,
            &self.queue,
            &self.render.uniform_buffer,
            level,
            key,
            notes,
        );
        if ok && !notes.is_empty() {
            self.upload_stats.summary_bytes +=
                notes.len() as u64 * std::mem::size_of::<NoteInstance>() as u64;
            self.upload_stats.summary_calls += 1;
        }
        ok
    }

    /// 提交本轮流式上传已写数据；上一批仍在 GPU 拷贝时先等待再提交下一批，
    /// 让主线程写下一批与 GPU 拷贝上一批重叠，同时把在途 staging 限制在一批。
    pub fn flush_cull_stream_writes(&mut self) {
        if self.cull_stream_flush_inflight
            && let Err(e) = self.device.poll(wgpu::PollType::wait_indefinitely())
        {
            tracing::error!("[cull] 流式上传等待 GPU 失败：{e}");
        }
        self.queue_submit([]);
        self.cull_stream_flush_inflight = true;
    }

    /// Whether GPU compute cull is ready (all notes have been uploaded).
    pub fn cull_ready(&self) -> bool {
        self.cull.is_ready()
    }

    /// Test/bench 专用：暴露渲染管线状态（draw args 缩放实验用）。
    #[cfg(test)]
    #[cfg(test)]
    pub(crate) fn render_state(&self) -> &RenderPipelineState {
        &self.render
    }

    /// 最近一帧 PR 音符的 LOD 块宽（tick）；`None` = 原始层。
    pub fn lod_block(&self) -> Option<u32> {
        self.last_lod_block
    }

    /// CPU 渲染路径回写当前 LOD 块宽（GPU cull 路径由 `draw` 每帧负责写，
    /// 调用方只在非 GPU cull 路径写，避免两处写值打架）。
    pub fn set_lod_block(&mut self, block: Option<u32>) {
        self.last_lod_block = block;
    }

    /// 设置是否启用 LOD 摘要层（设置项）。
    pub fn set_lod_enabled(&mut self, enabled: bool) {
        if self.lod_enabled == enabled {
            return;
        }
        self.lod_enabled = enabled;
        if enabled {
            // 关闭期间没有维护摘要；重新开启时强制全量上传重建。
            self.clear_cull_only();
        } else {
            // 关闭时释放全部摘要档位显存，原始层不动。
            self.cull.clear_summaries();
        }
    }

    /// 当前力度摘要快照（含身份与覆盖页）。
    pub fn velocity_snapshot(&self) -> Option<Arc<VelocitySnapshot>> {
        self.velocity_summary.snapshot()
    }

    /// 摘要内容世代：快照实体变化时 +1。上层混入 GPU 层缓存键。
    pub fn velocity_summary_gen(&self) -> u64 {
        self.velocity_summary.generation()
    }

    /// 当前 Layer 0 力度实例覆盖语义。
    pub fn velocity_layer_geometry(&self) -> Option<VelocityGeometry> {
        self.velocity_layer_geometry
    }

    /// 当前力度层几何是否精确对应当前数据键 + 选中轨集合，且覆盖可见 tick 区间。
    pub fn velocity_layer_is_current(
        &self,
        data_key: u64,
        track_selected: &std::collections::HashSet<u16>,
        visible_ticks: (u32, u32),
    ) -> bool {
        let sel_hash =
            crate::automation::velocity_manager::velocity_track_selection_hash(track_selected);
        let identity =
            crate::automation::velocity_manager::velocity_data_identity(data_key, sel_hash);
        self.velocity_layer_geometry.is_some_and(|g| {
            g.data_identity == identity && g.covers(visible_ticks.0, visible_ticks.1)
        })
    }

    pub fn set_velocity_layer_geometry(&mut self, geometry: Option<VelocityGeometry>) {
        self.velocity_layer_geometry = geometry;
    }

    /// 共享另一实例的力度摘要快照（AM 面板只读，不持有生命周期）。
    pub fn set_velocity_summary_shared(&mut self, snapshot: Option<Arc<VelocitySnapshot>>) {
        self.velocity_summary.share(snapshot);
    }

    /// 文档替换 / 关闭力度面板时清空摘要与实例层身份。
    pub fn clear_velocity_summary(&mut self) {
        self.velocity_summary.clear();
        self.velocity_layer_geometry = None;
    }

    /// 自动化曲线快照世代（快照切换时递增；供上层内容指纹判断重绘）。
    pub fn automation_curve_generation(&self) -> u64 {
        self.automation_curves.generation()
    }

    /// 当前世界坐标自动化快照的窗口起点 tick（世界曲线 shader 用其还原绝对位置）。
    pub fn automation_curve_tick_origin(&self) -> u32 {
        self.automation_curves
            .current()
            .map(|snap| snap.window.tick_lo)
            .unwrap_or(0)
    }

    /// 推进世界坐标自动化曲线快照：首次/身份变化同步构建，页内平移复用，
    /// 分页变化时单在途后台预取。
    pub fn update_automation_curves<F>(
        &mut self,
        plan: AutomationCurvePlan,
        build_input: F,
        wake: Option<AutomationCurveWake>,
    ) -> AutomationCurveUpdate
    where
        F: FnOnce(AutomationCurveWindow) -> AutomationCurveInput,
    {
        self.automation_curves.update(plan, build_input, wake)
    }

    /// A/B 基准用：关闭/开启世界曲线后台预取（默认开启）。
    #[cfg(test)]
    pub(crate) fn set_automation_prefetch_enabled(&mut self, enabled: bool) {
        self.automation_curves.set_prefetch_enabled(enabled);
    }

    /// 推进 AM 力度摘要后台生命周期；返回摘要是否被替换。
    pub fn poll_velocity_summary(
        &mut self,
        midi: Option<&Arc<yinhe_core::YinModel>>,
        track_visible: &[bool],
        data_key: u64,
        window: VelocityViewWindow,
    ) -> bool {
        let request = VelocityRequest { data_key, window };
        self.velocity_summary
            .poll(midi, track_visible, Some(request))
    }

    /// 推进力度摘要后台生命周期，并在新摘要完成时主动唤醒 UI。
    pub fn poll_velocity_summary_with_wake(
        &mut self,
        midi: Option<&Arc<yinhe_core::YinModel>>,
        track_visible: &[bool],
        data_key: u64,
        window: VelocityViewWindow,
        wake: Option<crate::automation::AutomationCurveWake>,
    ) -> bool {
        let request = VelocityRequest { data_key, window };
        self.velocity_summary
            .poll_with_wake(midi, track_visible, Some(request), wake)
    }

    /// 成员态力度选中置顶层：复用基础层当前实例，只叠加选中位。
    ///
    /// 缓存键命中时直接返回 false，不读取/复制基础层实例；仅在选区变化或
    /// 基础层重建后需要重传时拷贝一次，避免每帧 `.to_vec()` 克隆整份可见实例。
    pub fn upload_velocity_selected_overlay_from_base(
        &mut self,
        layer_base: usize,
        cache_key: u64,
    ) -> bool {
        let overlay_index = layer_base + 1;
        self.ensure_layer(overlay_index, LayerKind::Velocity);
        let Self {
            layers,
            device,
            queue,
            ..
        } = self;
        let (head, tail) = layers.split_at_mut(overlay_index);
        let base = match &head[layer_base] {
            AnyLayer::Velocity(slot) => slot.instances(),
            _ => &[],
        };
        let AnyLayer::Velocity(slot) = &mut tail[0] else {
            unreachable!()
        };
        let build = |out: &mut Vec<VelocityBarInstance>| {
            out.extend(base.iter().map(|m| VelocityBarInstance {
                // 保留合并线/仅圆点类型位，只叠加选中置顶层位。
                reserved: (m.reserved & !1) | 1,
                ..*m
            }));
        };
        if cache_key == 0 {
            slot.upload_force(device, queue, build);
            true
        } else {
            slot.upload(device, queue, cache_key, build)
        }
    }

    /// 最近一帧力度基础层实例（按绘制顺序，末尾最上层），供命中测试。
    ///
    /// 直接借用 Layer 0 的 CPU 实例数组，不再额外保存一份克隆。
    pub fn velocity_markers(&self) -> &[VelocityBarInstance] {
        match self.layers.first() {
            Some(AnyLayer::Velocity(slot)) => slot.instances(),
            _ => &[],
        }
    }

    /// 上一次 AM 力度层使用的选择指纹。
    pub fn velocity_selection_hash(&self) -> u64 {
        self.velocity_selection_hash
    }

    pub fn set_velocity_selection_hash(&mut self, hash: u64) {
        self.velocity_selection_hash = hash;
    }

    /// Drop all per-key GPU cull buffers and reset tracking so the next render
    /// treats the document as fresh (forces full upload on the next frame).
    ///
    /// Call when the active document changes (close / switch / new project) so
    /// note buffers from the previous document don't leak into the next render.
    pub fn clear_cull(&mut self) {
        if self.cull_stream_flush_inflight {
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
            self.cull_stream_flush_inflight = false;
        }
        self.cull.clear_cull();
        self.velocity_summary.clear();
        self.velocity_layer_geometry = None;
        self.automation_curves.reset();
    }

    /// 模式切换离开 GPU 裁剪时释放 cull 专属资源：Raw、摘要、工作区与键绑定，
    /// 并清掉状态栏档位；保留力度摘要与自动化曲线状态，不等待 GPU（已提交
    /// 命令由 wgpu 在完成前保活底层资源，逻辑计数立即释放）。
    pub fn release_cull_resources(&mut self) {
        self.clear_cull_only();
    }

    fn clear_cull_only(&mut self) {
        self.cull.clear_cull();
        self.last_lod_block = None;
    }

    /// Draw all layers into the given render target.
    /// Uses GPU compute cull for note layers if available, otherwise falls back
    /// to CPU-built layer data.
    /// 绘制完整画面，并返回本次实际采用的管线层（Raw / Summary）；
    /// 非 GPU cull 的 legacy/CPU 绘制路径返回 None。
    pub fn draw(
        &mut self,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        width: u32,
        height: u32,
    ) -> Option<ProgressiveLayer> {
        log::debug!(
            "[draw] enter cull_ready={} layers={}",
            self.cull.is_ready(),
            self.layers.len()
        );
        // 世界自动化曲线实例存相对快照窗口原点的 tick；绘制前把当前快照原点
        // 同步进 uniforms（未变化时 upload_uniforms 会去重跳过）。
        let automation_origin = self.automation_curve_tick_origin();
        if let Some(mut u) = self.cached_uniforms
            && u.automation_tick_origin != automation_origin
        {
            u.automation_tick_origin = automation_origin;
            self.upload_uniforms(u);
        }
        self.last_lod_block = None;
        self.last_draw_calls = 0;
        self.last_draw_entries = 0;
        if self.cull.is_ready() {
            let query = self.gpu_timer.as_mut().and_then(|t| t.start(0));
            self.last_submit_gpu_timed = query.is_some();
            Some(self.draw_with_cull_mode(target, width, height, true, query))
        } else {
            let base = self.cached_uniforms.unwrap_or_default();
            self.scaled_viewport_uniforms(&base, width, height);
            let query = self.gpu_timer.as_mut().and_then(|t| t.start(0));
            self.last_submit_gpu_timed = query.is_some();
            let had_query = query.is_some();
            let (calls, entries) = self.draw_legacy(encoder, target, width, height, query);
            if had_query {
                self.mark_gpu_timing_encoded();
            }
            self.last_draw_calls = calls;
            self.last_draw_entries = entries;
            None
        }
    }

    /// Draw decor → velocity → curve layers (shared by both draw paths).
    /// Notes are handled separately by each path (legacy: CPU-built note layers;
    /// cull: GPU compute culled notes).
    /// 返回 (draw commands, draw entries)。
    fn draw_static_layers(&self, pass: &mut RenderPass<'_>) -> (u32, u32) {
        let mut calls = 0u32;
        for layer in &self.layers {
            if layer.kind() == LayerKind::Decor {
                pass.set_pipeline(&self.render.pipeline);
                calls += layer.draw(pass, 0, None);
            }
        }
        for layer in &self.layers {
            if layer.kind() == LayerKind::Velocity {
                pass.set_pipeline(&self.render.velocity_pipeline);
                calls += layer.draw(pass, 0, Some(&self.render.index_buffer));
            }
        }
        for layer in &self.layers {
            if layer.kind() == LayerKind::Curve {
                pass.set_pipeline(&self.render.curve_pipeline);
                calls += layer.draw(pass, 0, None);
            }
        }
        // 折叠自动化预览叠加层：预乘 alpha + Max 混合，整层不透明度恒定，
        // 画在 curve 层之上、音符层之下。
        for layer in &self.layers {
            if layer.kind() == LayerKind::CurveOverlay {
                pass.set_pipeline(&self.render.curve_overlay_pipeline);
                calls += layer.draw(pass, 0, None);
            }
        }
        (calls, calls)
    }

    /// Legacy draw (no GPU cull): draw all decor layers then all note layers.
    ///
    /// Z-order: decor (bg + grid) → velocity bars → curve (automation) → notes
    fn draw_legacy(
        &mut self,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        width: u32,
        height: u32,
        query: Option<QuerySet>,
    ) -> (u32, u32) {
        let ts = query.as_ref().map(|qs| RenderPassTimestampWrites {
            query_set: qs,
            beginning_of_pass_write_index: Some(TS_RENDER_BEGIN),
            end_of_pass_write_index: None,
        });
        let depth = self.ensure_depth_for_viewport(width, height);
        let mut pass = crate::util::begin_pianoroll_pass_clear_ts(
            encoder,
            target,
            Some(&depth),
            &self.render.pipeline,
            &self.render.bind_group,
            width,
            height,
            true,
            ts,
        );

        let (mut calls, mut entries) = self.draw_static_layers(&mut pass);

        // Step 4: all note layers
        for layer in &self.layers {
            if layer.kind() == LayerKind::Note {
                pass.set_pipeline(&self.render.note_direct_pipeline);
                let n = layer.draw(&mut pass, 0, Some(&self.render.index_buffer));
                calls += n;
                entries += n;
            }
        }
        drop(pass);
        if let Some(qs) = query.as_ref() {
            self.encode_timing_end(encoder, target, qs);
        }
        (calls, entries)
    }

    /// Compute the visible key range from cached uniforms (PR mode only).
    /// Returns `(lo, hi)` inclusive. For non-PR modes, returns `(0, 127)` since
    /// the Y position depends on both key and track (can't skip by key alone).
    ///
    /// Adds 1 key of padding on each side to handle notes whose top/bottom edge
    /// peeks into the viewport due to sub-pixel rounding.
    fn visible_key_range(&self) -> (u8, u8) {
        match &self.cached_uniforms {
            Some(u) => visible_key_range_for(u),
            None => (0, 127),
        }
    }

    /// 当前设备/路径是否支持渐进分批绘制（至少要求 indirect 路径；
    /// 调用方应先确认 `cull_ready`）。
    /// 设置当前离屏目标的物理容量；深度附件必须与颜色附件同尺寸，
    /// 而视口/缩放仍使用绘制调用传入的有效视口尺寸。
    pub fn set_target_capacity(&mut self, width: u32, height: u32) {
        self.target_capacity = Some((width.max(1), height.max(1)));
    }

    fn ensure_depth_for_viewport(&mut self, width: u32, height: u32) -> TextureView {
        let (w, h) = self.target_capacity.unwrap_or((width, height));
        self.ensure_depth(w, h)
    }

    pub fn supports_progressive_batches(&self) -> bool {
        self.cull.use_indirect()
    }

    /// 某个层按当前 cached_uniforms 的可见 key 范围生成的渐进工作；
    /// 尚未上传 uniforms 时返回空工作。
    pub fn progressive_visible_work(
        &self,
        layer: ProgressiveLayer,
        uniforms: &Uniforms,
    ) -> ProgressiveWork {
        if self.cached_uniforms.is_none() {
            return ProgressiveWork::default();
        }
        let (key_lo, key_hi) = self.visible_key_range();
        self.cull.visible_work(layer, key_lo, key_hi, uniforms)
    }

    /// 是否启用 LOD 摘要层。
    pub fn lod_enabled(&self) -> bool {
        self.lod_enabled
    }

    /// 清空 target 并绘制静态层（decor/velocity/curve/curveOverlay），
    /// 不画音符/ghost，不占用或提交 cull 工作区。
    #[cfg(test)]
    pub(crate) fn clear_progressive_target(
        &mut self,
        target: &TextureView,
        width: u32,
        height: u32,
    ) {
        if width == 0 || height == 0 {
            return;
        }
        let depth = self.ensure_depth_for_viewport(width, height);
        let mut enc = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor::default());
        {
            let mut pass = crate::util::begin_pianoroll_pass_clear(
                &mut enc,
                target,
                Some(&depth),
                &self.render.pipeline,
                &self.render.bind_group,
                width,
                height,
                true,
            );
            let _ = self.draw_static_layers(&mut pass);
        }
        self.queue_submit([enc.finish()]);
    }

    /// 强制按指定摘要档位完成一次完整底图绘制：清目标 + 静态层 + 摘要 cull/
    /// 音符（不含即时叠加层）。档位未就绪、设备不支持 indirect 或 dispatch
    /// 失败时返回 None 且不提交半成品。
    pub fn draw_summary_forced(
        &mut self,
        target: &TextureView,
        width: u32,
        height: u32,
        level: usize,
    ) -> Option<ProgressiveLayer> {
        if width == 0 || height == 0 {
            return None;
        }
        if !self.cull.use_indirect() || !self.cull.summary_level_ready(level) {
            return None;
        }
        let lod_block = self.cull.summary_blocks().get(level).copied()?;
        let (key_lo, key_hi) = self.visible_key_range();
        let base = self.cached_uniforms.unwrap_or_default();
        let uniforms = self.scaled_viewport_uniforms(&base, width, height);
        self.cull.invalidate_dispatch_cache();
        let query = self.gpu_timer.as_mut().and_then(|timer| timer.start(0));
        let mut enc = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor::default());
        let executed = self.cull.dispatch_summary_timed(
            &mut enc,
            &self.queue,
            key_lo,
            key_hi,
            level,
            &uniforms,
            query.as_ref(),
        );
        if !executed {
            self.cancel_gpu_timing();
            return None;
        }
        self.upload_stats.args_bytes += (KEY_COUNT * 64 * 4) as u64;
        self.upload_stats.args_calls += 1;
        let mut calls = 0u32;
        let mut entries = 0u32;
        let notes_ts = query.as_ref().map(|qs| RenderPassTimestampWrites {
            query_set: qs,
            beginning_of_pass_write_index: Some(TS_RENDER_BEGIN),
            end_of_pass_write_index: None,
        });
        let depth = self.ensure_depth_for_viewport(width, height);
        let mut pass = crate::util::begin_pianoroll_pass_clear_ts(
            &mut enc,
            target,
            Some(&depth),
            &self.render.pipeline,
            &self.render.bind_group,
            width,
            height,
            true,
            notes_ts,
        );
        let (c, e) = self.draw_static_layers(&mut pass);
        calls += c;
        entries += e;
        let (c, e) = self.cull.draw_summary_indirect(
            &mut pass,
            &self.render.note_pipeline,
            &self.render.bind_group,
            &self.render.index_buffer,
            key_lo,
            key_hi,
            level,
            &uniforms,
        );
        calls += c;
        entries += e;
        drop(pass);
        if let Some(qs) = query.as_ref() {
            self.encode_timing_end(&mut enc, target, qs);
            self.mark_gpu_timing_encoded();
        }
        self.queue_submit([enc.finish()]);
        if query.is_some() {
            self.notify_submitted();
        }
        self.last_submit_gpu_timed = query.is_some();
        self.cull.workspace().frame_submitted(&self.queue);
        self.last_lod_block = Some(lod_block);
        self.last_draw_calls = calls;
        self.last_draw_entries = entries;
        Some(ProgressiveLayer::Summary(level))
    }

    /// 选中轨道两阶段渐进所需：当前是否存在需要置顶的选中轨道。
    pub fn progressive_has_selected_tracks(&self) -> bool {
        self.cull.has_selected_tracks()
    }

    /// 向保留内容的 target 叠加一批原始层 cull 结果。默认同时绘制未选中与选中分区。
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(crate) fn render_progressive_batch_raw(
        &mut self,
        target: &TextureView,
        width: u32,
        height: u32,
        uniforms: &Uniforms,
        segments: &[KeyChunkRange],
        finish: bool,
    ) -> bool {
        self.render_progressive_batch_raw_phase(
            target,
            width,
            height,
            uniforms,
            segments,
            ProgressivePhase::Both,
            finish,
        )
    }

    /// 同上，但可指定本批只画未选中/只画选中分区，用于跨帧保持选中置顶。
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(crate) fn render_progressive_batch_raw_phase(
        &mut self,
        target: &TextureView,
        width: u32,
        height: u32,
        uniforms: &Uniforms,
        segments: &[KeyChunkRange],
        phase: ProgressivePhase,
        finish: bool,
    ) -> bool {
        self.render_progressive_batch_phase(
            target,
            width,
            height,
            uniforms,
            ProgressiveLayer::Raw,
            segments,
            phase,
            finish,
        )
    }

    /// 设备是否支持 GPU Timestamp Query（用于渐进批次/整帧真实耗时测量）。
    pub fn supports_gpu_timestamps(&self) -> bool {
        self.gpu_timer.is_some()
    }

    /// 最近一次提交是否带 GPU 时间戳测量（上层按提交粒度决定是否等待真实耗时）。
    pub fn last_submit_gpu_timed(&self) -> bool {
        self.last_submit_gpu_timed
    }

    /// 非阻塞查询 GPU 时间戳（调用方保持每帧 `device.poll(Poll)`）。
    pub fn poll_gpu_timing(&mut self) -> GpuTimingPoll {
        self.gpu_timer
            .as_mut()
            .map(|timer| timer.poll())
            .unwrap_or(GpuTimingPoll::Idle)
    }

    /// 取消一次正在编码的时间戳测量（提交被放弃时调用）。
    fn cancel_gpu_timing(&mut self) {
        if let Some(timer) = self.gpu_timer.as_mut() {
            timer.cancel_recording();
        }
        self.last_submit_gpu_timed = false;
    }

    /// 已对 encoder 编码 resolve 后标记；供调用方在 `queue.submit` 后通知发起 map。
    fn mark_gpu_timing_encoded(&mut self) -> bool {
        let Some(timer) = self.gpu_timer.as_mut() else {
            return false;
        };
        timer.mark_encoded();
        true
    }

    /// 单提交多任务批次：只在整笔提交开始写一次时间戳起点，避免多 pass 重写
    /// 同一 query 槽位；compute 时间槽保持 0，由读回侧按 render 窗口计总耗时。
    fn encode_timing_begin(
        &self,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        qs: &QuerySet,
    ) {
        let Some(timer) = self.gpu_timer.as_ref() else {
            return;
        };
        if timer.supports_inside_encoders() {
            encoder.write_timestamp(qs, TS_RENDER_BEGIN);
        } else {
            let begin_ts = RenderPassTimestampWrites {
                query_set: qs,
                beginning_of_pass_write_index: Some(TS_RENDER_BEGIN),
                end_of_pass_write_index: None,
            };
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("gpu_ts_begin_marker"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    depth_slice: None,
                    ops: Operations {
                        load: LoadOp::Load,
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: Some(begin_ts),
                ..Default::default()
            });
            pass.set_viewport(0.0, 0.0, 1.0, 1.0, 0.0, 1.0);
            pass.set_scissor_rect(0, 0, 1, 1);
            pass.set_pipeline(&self.render.timestamp_pipeline);
            pass.set_bind_group(0, &self.render.bind_group, &[]);
            pass.draw(0..6, 0..1);
        }
    }

    /// 编码整帧/批次收尾时间戳并 resolve 到 readback 缓冲。
    fn encode_timing_end(&self, encoder: &mut CommandEncoder, target: &TextureView, qs: &QuerySet) {
        let Some(timer) = self.gpu_timer.as_ref() else {
            return;
        };
        if timer.supports_inside_encoders() {
            timer.write_end_timestamp(encoder);
        } else {
            // Metal SBA 的 startOfVertex 采样必须真的发出一次顶点绘制：写进
            // 1×1 标记纹理，不修改任何可见目标像素；resolve 在同一个 encoder。
            let end_ts = RenderPassTimestampWrites {
                query_set: qs,
                beginning_of_pass_write_index: Some(TS_RENDER_END),
                end_of_pass_write_index: None,
            };
            // 与真实 render pass 使用同一目标纹理建立依赖顺序；零写掩码
            // 保证不修改目标像素，仅触发 Metal startOfVertex 时间戳采样。
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("gpu_ts_end_marker"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    depth_slice: None,
                    ops: Operations {
                        load: LoadOp::Load,
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: Some(end_ts),
                ..Default::default()
            });
            pass.set_viewport(0.0, 0.0, 1.0, 1.0, 0.0, 1.0);
            pass.set_scissor_rect(0, 0, 1, 1);
            pass.set_pipeline(&self.render.timestamp_pipeline);
            pass.set_bind_group(0, &self.render.bind_group, &[]);
            pass.draw(0..6, 0..1);
        }
        timer.encode_resolve(encoder);
    }

    /// 调用方自行 submit encoder 后通知：立即发起时间戳 map（非阻塞）。
    pub fn notify_submitted(&mut self) {
        if let Some(timer) = self.gpu_timer.as_mut() {
            timer.after_submit();
        }
    }

    /// 兼容旧调用：只取回已就绪的有效耗时；无效/等待中返回 None。
    #[cfg(test)]
    pub(crate) fn take_gpu_timing(&mut self) -> Option<crate::gpu_timer::GpuPassTiming> {
        match self.poll_gpu_timing() {
            GpuTimingPoll::Ready(timing) => Some(timing),
            _ => None,
        }
    }

    /// 渐进分批绘制通用入口：指定摘要/原始层、选中阶段与是否收尾。
    /// 目标保留已有内容（LoadOp::Load）；即时叠加层由最终合成单独绘制。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub fn render_progressive_batch_phase(
        &mut self,
        target: &TextureView,
        width: u32,
        height: u32,
        uniforms: &Uniforms,
        layer: ProgressiveLayer,
        segments: &[KeyChunkRange],
        phase: ProgressivePhase,
        finish: bool,
    ) -> bool {
        self.render_progressive_batch_phase_impl(
            target, width, height, uniforms, layer, segments, phase, finish, false,
        )
    }

    /// 单纹理渐进首批：在同一次提交/首个 RenderPass 中完成清空、静态层与
    /// 首批音符绘制（LoadOp::Clear），消除专门的清空空白帧。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub fn render_progressive_first_batch_phase(
        &mut self,
        target: &TextureView,
        width: u32,
        height: u32,
        uniforms: &Uniforms,
        layer: ProgressiveLayer,
        segments: &[KeyChunkRange],
        phase: ProgressivePhase,
        finish: bool,
    ) -> bool {
        self.render_progressive_batch_phase_impl(
            target, width, height, uniforms, layer, segments, phase, finish, true,
        )
    }

    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    fn render_progressive_batch_phase_impl(
        &mut self,
        target: &TextureView,
        width: u32,
        height: u32,
        uniforms: &Uniforms,
        layer: ProgressiveLayer,
        segments: &[KeyChunkRange],
        phase: ProgressivePhase,
        finish: bool,
        clear_target: bool,
    ) -> bool {
        if segments.is_empty() && !finish && !clear_target {
            return true;
        }
        if width == 0 || height == 0 {
            return false;
        }
        if !self.cull.use_indirect() {
            return false;
        }
        let scaled_uniforms = self.scaled_viewport_uniforms(uniforms, width, height);
        let uniforms = &scaled_uniforms;
        let has_work = !segments.is_empty();
        let segment_chunks: u64 = segments.iter().map(|s| u64::from(s.chunks)).sum();
        // 仅对含 compute cull 的真实批次记录时间戳；空 segments 不参与预算反馈。
        let query = if has_work {
            self.gpu_timer
                .as_mut()
                .and_then(|timer| timer.start(segment_chunks))
        } else {
            None
        };
        let mut enc = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor::default());
        if has_work {
            let dispatched = self.cull.dispatch_progressive_batch(
                &mut enc,
                &self.queue,
                layer,
                segments,
                uniforms,
                query.as_ref(),
            );
            if !dispatched {
                if let Some(timer) = self.gpu_timer.as_mut() {
                    timer.cancel_recording();
                }
                self.last_submit_gpu_timed = false;
                return false;
            }
            self.upload_stats.args_bytes += (KEY_COUNT * 64 * 4) as u64;
            self.upload_stats.args_calls += 1;
        }
        let mut calls = 0u32;
        let mut entries = 0u32;
        let depth = self.ensure_depth_for_viewport(width, height);
        if clear_target || has_work {
            let notes_ts = query.as_ref().map(|qs| RenderPassTimestampWrites {
                query_set: qs,
                beginning_of_pass_write_index: Some(TS_RENDER_BEGIN),
                end_of_pass_write_index: None,
            });
            let mut pass = crate::util::begin_pianoroll_pass_clear_ts(
                &mut enc,
                target,
                Some(&depth),
                &self.render.pipeline,
                &self.render.bind_group,
                width,
                height,
                clear_target,
                notes_ts,
            );
            if clear_target {
                let (c, e) = self.draw_static_layers(&mut pass);
                calls += c;
                entries += e;
            }
            if has_work {
                let (c, e) = self.cull.draw_progressive_batch_indirect(
                    &mut pass,
                    &self.render.note_pipeline,
                    &self.render.bind_group,
                    &self.render.index_buffer,
                    layer,
                    segments,
                    phase,
                );
                calls += c;
                entries += e;
            }
            drop(pass);
        }
        if let Some(qs) = query.as_ref() {
            // Apple Metal 的 RenderPass SBA 只可靠写入 pass 开始时间戳（endOfFragment
            // 可能保持 0）；用紧随其后的空 render pass 开始时间戳作为整体收尾标记。
            self.encode_timing_end(&mut enc, target, qs);
        }
        if query.is_some() {
            self.mark_gpu_timing_encoded();
            self.last_submit_gpu_timed = true;
        } else {
            self.last_submit_gpu_timed = false;
        }
        self.queue_submit([enc.finish()]);
        if query.is_some() {
            self.notify_submitted();
        }
        if has_work {
            self.cull.workspace().frame_submitted(&self.queue);
        }
        if finish {
            self.last_lod_block = match layer {
                ProgressiveLayer::Raw => None,
                ProgressiveLayer::Summary(level) => {
                    crate::pianoroll::SUMMARY_BLOCK_TICKS.get(level).copied()
                }
            };
        }
        self.last_draw_calls = calls;
        self.last_draw_entries = entries;
        true
    }

    /// 在单张纹理的局部物理矩形内执行一次渐进批次：
    /// - 首个批次可在局部矩形内清透明（保留纹理其他区域）；
    /// - 后续批次只叠加绘制；
    /// - 使用调用方提供的虚拟 uniforms（局部坐标），结束恢复原 uniforms。
    #[allow(clippy::too_many_arguments)]
    fn render_progressive_rect_batch_phase(
        &mut self,
        target: &TextureView,
        viewport: (u32, u32),
        rect: (u32, u32, u32, u32),
        clear_rect: bool,
        uniforms: &Uniforms,
        restore_uniforms: &Uniforms,
        layer: ProgressiveLayer,
        segments: &[KeyChunkRange],
        phase: ProgressivePhase,
        finish: bool,
    ) -> bool {
        let (_px, _py, pw, ph) = rect;
        if pw == 0 || ph == 0 {
            return false;
        }
        let has_work = !segments.is_empty();
        if !clear_rect && !has_work {
            return true;
        }
        if !self.cull.use_indirect() {
            return false;
        }
        let segment_chunks: u64 = segments.iter().map(|s| u64::from(s.chunks)).sum();
        let restore = *restore_uniforms;
        let scaled_uniforms = self.scaled_viewport_uniforms(uniforms, viewport.0, viewport.1);
        let uniforms = &scaled_uniforms;
        let query = if has_work {
            self.gpu_timer
                .as_mut()
                .and_then(|timer| timer.start(segment_chunks))
        } else {
            None
        };
        let mut enc = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("progressive_rect_batch"),
            });
        if has_work {
            let dispatched = self.cull.dispatch_progressive_batch(
                &mut enc,
                &self.queue,
                layer,
                segments,
                uniforms,
                query.as_ref(),
            );
            if !dispatched {
                if let Some(timer) = self.gpu_timer.as_mut() {
                    timer.cancel_recording();
                }
                self.cached_uniforms = None;
                self.upload_uniforms(restore);
                self.last_submit_gpu_timed = false;
                return false;
            }
            self.upload_stats.args_bytes += (KEY_COUNT * 64 * 4) as u64;
            self.upload_stats.args_calls += 1;
        }
        let notes_ts = query.as_ref().map(|qs| RenderPassTimestampWrites {
            query_set: qs,
            beginning_of_pass_write_index: Some(TS_RENDER_BEGIN),
            end_of_pass_write_index: None,
        });
        let depth = self.ensure_depth_for_viewport(viewport.0, viewport.1);
        let mut pass = crate::util::begin_pianoroll_pass_rect_load_ts(
            &mut enc,
            target,
            Some(&depth),
            &self.render.clear_pipeline,
            &self.render.bind_group,
            viewport,
            rect,
            notes_ts,
        );
        if clear_rect {
            pass.draw(0..6, 0..1);
        }
        let mut calls = 0u32;
        let mut entries = 0u32;
        if has_work {
            let (c, e) = self.cull.draw_progressive_batch_indirect(
                &mut pass,
                &self.render.note_pipeline,
                &self.render.bind_group,
                &self.render.index_buffer,
                layer,
                segments,
                phase,
            );
            calls += c;
            entries += e;
        }
        drop(pass);
        if let Some(qs) = query.as_ref() {
            self.encode_timing_end(&mut enc, target, qs);
            self.mark_gpu_timing_encoded();
        }
        self.queue_submit([enc.finish()]);
        if query.is_some() {
            self.notify_submitted();
            self.last_submit_gpu_timed = true;
        } else {
            self.last_submit_gpu_timed = false;
        }
        if has_work {
            self.cull.workspace().frame_submitted(&self.queue);
        }
        if finish {
            self.last_lod_block = match layer {
                ProgressiveLayer::Raw => None,
                ProgressiveLayer::Summary(level) => {
                    crate::pianoroll::SUMMARY_BLOCK_TICKS.get(level).copied()
                }
            };
        }
        self.last_draw_calls = calls;
        self.last_draw_entries = entries;
        self.cached_uniforms = None;
        self.upload_uniforms(restore);
        true
    }

    /// 旧 CPU 音符层局部矩形补画：在 Load 通道中按 scissor 清成透明并重画
    /// 给定音符层的全部实例，保留目标其他区域与既有旁观音符行。用于 CPU
    /// 异步窗口路径在隐藏源变化当帧同步更新当前显示纹理（同队列 FIFO 保证
    /// 随后 egui 采样看到新底图），不触发全曲 cull 或整窗重传。
    pub fn render_legacy_note_rects(
        &mut self,
        target: &TextureView,
        viewport: (u32, u32),
        uniforms: &Uniforms,
        layer_index: usize,
        rects: &[(u32, u32, u32, u32)],
    ) -> bool {
        if rects.is_empty() {
            return true;
        }
        if viewport.0 == 0 || viewport.1 == 0 {
            return false;
        }
        let _scaled = self.scaled_viewport_uniforms(uniforms, viewport.0, viewport.1);
        let depth = self.ensure_depth_for_viewport(viewport.0, viewport.1);
        let mut enc = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("legacy_note_rect_patch"),
            });
        let (mut calls, mut entries) = (0u32, 0u32);
        {
            let Some(AnyLayer::Note(layer)) = self.layers.get(layer_index) else {
                return false;
            };
            for &rect in rects {
                if rect.2 == 0 || rect.3 == 0 {
                    continue;
                }
                let mut pass = crate::util::begin_pianoroll_pass_rect_load_ts(
                    &mut enc,
                    target,
                    Some(&depth),
                    &self.render.clear_pipeline,
                    &self.render.bind_group,
                    viewport,
                    rect,
                    None,
                );
                pass.draw(0..6, 0..1);
                pass.set_pipeline(&self.render.note_direct_pipeline);
                calls += layer.draw(&mut pass, 0, Some(&self.render.index_buffer));
                entries += layer.instance_count() as u32;
            }
        }
        self.queue.submit(std::iter::once(enc.finish()));
        self.last_draw_calls = calls;
        self.last_draw_entries = entries;
        self.cached_uniforms = None;
        true
    }

    /// 在一次 GPU 提交内顺序执行多个局部矩形渐进批次（同一目标纹理）。
    ///
    /// 每个任务可带不同渲染 uniforms 与局部矩形：任务 uniforms/dispatch args 先
    /// 写入持久 staging，再在编码器内按任务顺序 copy 到共享 binding 缓冲，
    /// 确保 GPU 实际执行每个 compute/render pass 时读到各自参数。Workspace
    /// 缓冲在同一编码器内按 pass 顺序复用（命令顺序 + 自动 barrier 保证读写
    /// 隔离）。整笔只做一次 queue.submit / in-flight 跟踪。
    pub fn render_progressive_rect_batches(
        &mut self,
        target: &TextureView,
        viewport: (u32, u32),
        restore_uniforms: &Uniforms,
        batches: &[ProgressiveRectBatch],
    ) -> bool {
        if batches.is_empty() {
            return true;
        }
        if batches.len() == 1 {
            let b = &batches[0];
            return self.render_progressive_rect_batch_phase(
                target,
                viewport,
                b.rect,
                b.clear_rect,
                &b.uniforms,
                restore_uniforms,
                b.layer,
                &b.segments,
                b.phase,
                b.finish,
            );
        }
        if viewport.0 == 0 || viewport.1 == 0 {
            return false;
        }
        let active: Vec<usize> = batches
            .iter()
            .enumerate()
            .filter(|(_, b)| {
                b.rect.2 > 0 && b.rect.3 > 0 && (b.clear_rect || !b.segments.is_empty())
            })
            .map(|(i, _)| i)
            .collect();
        if active.is_empty() {
            return true;
        }
        if !self.cull.use_indirect() {
            return false;
        }
        let any_work = active.iter().any(|&i| !batches[i].segments.is_empty());
        let work_tasks = active
            .iter()
            .filter(|&&i| !batches[i].segments.is_empty())
            .count();
        let total_chunks: u64 = active
            .iter()
            .flat_map(|&i| batches[i].segments.iter())
            .map(|s| u64::from(s.chunks))
            .sum();
        let uniform_size = std::mem::size_of::<Uniforms>() as u64;
        let uniform_stride = uniform_size.div_ceil(256) * 256;
        let args_stride = (KEY_COUNT * 64 * 4) as u64;
        let needed = active.len() as u64 * uniform_stride + work_tasks as u64 * args_stride;
        if self
            .progressive_staging
            .as_ref()
            .is_none_or(|buf| buf.size() < needed)
        {
            let cap = needed.next_power_of_two().max(64 * 1024);
            self.progressive_staging = Some(TrackedBuffer::new(
                &self.device,
                &BufferDescriptor {
                    label: Some("progressive_rect_batch_staging"),
                    size: cap,
                    usage: BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
            ));
        }
        let Some(staging) = self
            .progressive_staging
            .as_ref()
            .map(|buf| buf.inner().clone())
        else {
            return false;
        };
        let uniform_buffer = self.render.uniform_buffer.inner().clone();
        let query = if total_chunks > 0 {
            self.gpu_timer
                .as_mut()
                .and_then(|timer| timer.start(total_chunks))
        } else {
            None
        };
        let mut enc = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("progressive_rect_batch_multi"),
            });
        if let Some(qs) = query.as_ref() {
            self.encode_timing_begin(&mut enc, target, qs);
        }
        let mut calls = 0u32;
        let mut entries = 0u32;
        let mut uniform_offset = 0u64;
        let mut args_offset = active.len() as u64 * uniform_stride;
        let depth = self.ensure_depth_for_viewport(viewport.0, viewport.1);
        for &index in &active {
            let b = &batches[index];
            let scaled = Self::scaled_uniforms(&b.uniforms, viewport.0, viewport.1);
            self.queue
                .write_buffer(&staging, uniform_offset, bytemuck::bytes_of(&scaled));
            enc.copy_buffer_to_buffer(&staging, uniform_offset, &uniform_buffer, 0, uniform_size);
            self.upload_stats.uniform_bytes += uniform_size;
            self.upload_stats.uniform_calls += 1;
            uniform_offset += uniform_stride;
            let has_work = !b.segments.is_empty();
            if has_work {
                let dispatched = self.cull.dispatch_progressive_batch_staged(
                    &mut enc,
                    &self.queue,
                    b.layer,
                    &b.segments,
                    &scaled,
                    None,
                    &staging,
                    args_offset,
                );
                if !dispatched {
                    if query.is_some()
                        && let Some(timer) = self.gpu_timer.as_mut()
                    {
                        timer.cancel_recording();
                    }
                    self.last_submit_gpu_timed = false;
                    self.cached_uniforms = None;
                    self.upload_uniforms(*restore_uniforms);
                    return false;
                }
                args_offset += args_stride;
                self.upload_stats.args_bytes += args_stride;
                self.upload_stats.args_calls += 1;
            }
            let mut pass = crate::util::begin_pianoroll_pass_rect_load_ts(
                &mut enc,
                target,
                Some(&depth),
                &self.render.clear_pipeline,
                &self.render.bind_group,
                viewport,
                b.rect,
                None,
            );
            if b.clear_rect {
                pass.draw(0..6, 0..1);
            }
            if has_work {
                let (c, e) = self.cull.draw_progressive_batch_indirect(
                    &mut pass,
                    &self.render.note_pipeline,
                    &self.render.bind_group,
                    &self.render.index_buffer,
                    b.layer,
                    &b.segments,
                    b.phase,
                );
                calls += c;
                entries += e;
            }
            drop(pass);
            if b.finish {
                self.last_lod_block = match b.layer {
                    ProgressiveLayer::Raw => None,
                    ProgressiveLayer::Summary(level) => {
                        crate::pianoroll::SUMMARY_BLOCK_TICKS.get(level).copied()
                    }
                };
            }
        }
        if let Some(qs) = query.as_ref() {
            self.encode_timing_end(&mut enc, target, qs);
            self.mark_gpu_timing_encoded();
            self.last_submit_gpu_timed = true;
        } else {
            self.last_submit_gpu_timed = false;
        }
        self.queue_submit([enc.finish()]);
        if query.is_some() {
            self.notify_submitted();
        }
        if any_work {
            self.cull.workspace().frame_submitted(&self.queue);
        }
        self.last_draw_calls = calls;
        self.last_draw_entries = entries;
        self.cached_uniforms = None;
        self.upload_uniforms(*restore_uniforms);
        true
    }

    /// 指定 key 子树范围的渐进可见工作（用于缩放按音高行分区更新）。
    pub fn progressive_visible_work_in_keys(
        &self,
        layer: ProgressiveLayer,
        uniforms: &Uniforms,
        key_lo: u8,
        key_hi: u8,
    ) -> ProgressiveWork {
        if self.cached_uniforms.is_none() || key_hi < key_lo {
            return ProgressiveWork::default();
        }
        self.cull.visible_work(layer, key_lo, key_hi, uniforms)
    }

    /// GPU compute cull draw: dispatch cull pass, then draw layers.
    ///
    /// Z-order: decor (bg + grid) → velocity bars → curve (automation) → culled notes.
    fn draw_with_cull_mode(
        &mut self,
        target: &TextureView,
        width: u32,
        height: u32,
        clear: bool,
        query: Option<QuerySet>,
    ) -> ProgressiveLayer {
        tracing::debug!(
            "[cull-draw] is_ready={} cached_scroll_x={:?} cached_ppu={:?} cached_mode={:?}",
            self.cull.is_ready(),
            self.cached_uniforms.as_ref().map(|u| u.scroll_x),
            self.cached_uniforms.as_ref().map(|u| u.pixels_per_tick),
            self.cached_uniforms.as_ref().map(|u| u.mode),
        );
        let (key_lo, key_hi) = self.visible_key_range();
        let base = self.cached_uniforms.unwrap_or_default();
        let uniforms = self.scaled_viewport_uniforms(&base, width, height);
        let depth = self.ensure_depth_for_viewport(width, height);
        // 桌面间接绘制（零回读）vs Adreno 回读分支
        if self.cull.use_indirect() {
            // ppu 很小（块宽 ≤ SUMMARY_MAX_PX）时改走 LOD 摘要层：cull 与
            // 绘制量从「原始音符数」降到「摘要段数」。选择是 ppu 的连续函数；
            // 目标档未上传（异常/显存降级）时向更细的档回退，再不行用原始层。
            let summary_blocks = self.cull.summary_blocks();
            let summary_level = if self.lod_enabled && self.cull.summary_ready() {
                crate::pianoroll::select_summary_level_in(summary_blocks, uniforms.pixels_per_tick)
                    .and_then(|best| {
                        (best..summary_blocks.len())
                            .find(|&level| self.cull.summary_level_ready(level))
                    })
            } else {
                None
            };
            let mut enc = self
                .device
                .create_command_encoder(&CommandEncoderDescriptor::default());
            let mut calls = 0u32;
            let mut entries = 0u32;
            if let Some(level) = summary_level {
                self.last_lod_block = summary_blocks.get(level).copied();
                let executed = self.cull.dispatch_summary_timed(
                    &mut enc,
                    &self.queue,
                    key_lo,
                    key_hi,
                    level,
                    &uniforms,
                    query.as_ref(),
                );
                if executed {
                    self.upload_stats.args_bytes += (KEY_COUNT * 64 * 4) as u64;
                    self.upload_stats.args_calls += 1;
                }
                let notes_ts = query.as_ref().map(|qs| RenderPassTimestampWrites {
                    query_set: qs,
                    beginning_of_pass_write_index: Some(TS_RENDER_BEGIN),
                    end_of_pass_write_index: None,
                });
                let mut pass = crate::util::begin_pianoroll_pass_clear_ts(
                    &mut enc,
                    target,
                    Some(&depth),
                    &self.render.pipeline,
                    &self.render.bind_group,
                    width,
                    height,
                    clear,
                    notes_ts,
                );
                let (c, e) = self.draw_static_layers(&mut pass);
                calls += c;
                entries += e;
                let (c, e) = self.cull.draw_summary_indirect(
                    &mut pass,
                    &self.render.note_pipeline,
                    &self.render.bind_group,
                    &self.render.index_buffer,
                    key_lo,
                    key_hi,
                    level,
                    &uniforms,
                );
                calls += c;
                entries += e;
                drop(pass);
                if let Some(qs) = query.as_ref() {
                    self.encode_timing_end(&mut enc, target, qs);
                    self.mark_gpu_timing_encoded();
                }
                self.queue_submit([enc.finish()]);
                if query.is_some() {
                    self.notify_submitted();
                }
                self.last_submit_gpu_timed = query.is_some();
                self.cull.workspace().frame_submitted(&self.queue);
                self.last_draw_calls = calls;
                self.last_draw_entries = entries;
                return ProgressiveLayer::Summary(level);
            }
            self.last_lod_block = None;
            // 单 encoder：compute cull → render pass，GPU 内 barrier，无 CPU 同步
            let executed = self.cull.dispatch_cull_timed(
                &mut enc,
                &self.queue,
                key_lo,
                key_hi,
                &uniforms,
                query.as_ref(),
            );
            if executed {
                self.upload_stats.args_bytes += (KEY_COUNT * 64 * 4) as u64;
                self.upload_stats.args_calls += 1;
            }
            let notes_ts = query.as_ref().map(|qs| RenderPassTimestampWrites {
                query_set: qs,
                beginning_of_pass_write_index: Some(TS_RENDER_BEGIN),
                end_of_pass_write_index: None,
            });
            let mut pass = crate::util::begin_pianoroll_pass_clear_ts(
                &mut enc,
                target,
                Some(&depth),
                &self.render.pipeline,
                &self.render.bind_group,
                width,
                height,
                clear,
                notes_ts,
            );
            let (c, e) = self.draw_static_layers(&mut pass);
            calls += c;
            entries += e;
            let (c, e) = self.cull.draw_visible_notes_indirect(
                &mut pass,
                &self.render.note_pipeline,
                &self.render.bind_group,
                &self.render.index_buffer,
                key_lo,
                key_hi,
                &uniforms,
            );
            calls += c;
            entries += e;
            drop(pass);
            if let Some(qs) = query.as_ref() {
                self.encode_timing_end(&mut enc, target, qs);
                self.mark_gpu_timing_encoded();
            }
            self.queue_submit([enc.finish()]);
            if query.is_some() {
                self.notify_submitted();
            }
            self.last_submit_gpu_timed = query.is_some();
            self.cull.workspace().frame_submitted(&self.queue);
            self.last_draw_calls = calls;
            self.last_draw_entries = entries;
            return ProgressiveLayer::Raw;
        }
        // Adreno 分支：compute 单独提交后同步读回，再渲染
        let mut calls = 0u32;
        let mut entries = 0u32;
        let mut enc = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor::default());
        let executed = self.cull.dispatch_cull_timed(
            &mut enc,
            &self.queue,
            key_lo,
            key_hi,
            &uniforms,
            query.as_ref(),
        );
        if executed {
            self.upload_stats.args_bytes += (KEY_COUNT * 64 * 4) as u64;
            self.upload_stats.args_calls += 1;
            self.queue_submit([enc.finish()]);
            self.cull.readback_args_to_cpu(&self.device, &self.queue);
        }

        let mut enc2 = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor::default());
        let notes_ts = query.as_ref().map(|qs| RenderPassTimestampWrites {
            query_set: qs,
            beginning_of_pass_write_index: Some(TS_RENDER_BEGIN),
            end_of_pass_write_index: None,
        });
        let mut pass = crate::util::begin_pianoroll_pass_clear_ts(
            &mut enc2,
            target,
            Some(&depth),
            &self.render.pipeline,
            &self.render.bind_group,
            width,
            height,
            clear,
            notes_ts,
        );

        let (c, e) = self.draw_static_layers(&mut pass);
        calls += c;
        entries += e;

        let (c, e) = self.cull.draw_visible_notes(
            &mut pass,
            &self.render.note_pipeline,
            &self.render.bind_group,
            &self.render.index_buffer,
            key_lo,
            key_hi,
            &uniforms,
        );
        calls += c;
        entries += e;
        drop(pass);
        if let Some(qs) = query.as_ref() {
            self.encode_timing_end(&mut enc2, target, qs);
            self.mark_gpu_timing_encoded();
        }
        self.queue_submit([enc2.finish()]);
        if query.is_some() {
            self.notify_submitted();
        }
        self.last_submit_gpu_timed = query.is_some();
        self.cull.workspace().frame_submitted(&self.queue);
        self.last_draw_calls = calls;
        self.last_draw_entries = entries;
        ProgressiveLayer::Raw
    }

    /// 当前 GPU 主题（从全局读取，随用户主题切换自动更新）。
    pub fn theme(&self) -> yinhe_theme::GpuTheme {
        yinhe_theme::current_gpu_theme()
    }
}

/// 由给定 uniforms 计算 PR 可见键范围（纵向/AR 返回全范围，由 GPU 再裁）。
fn visible_key_range_for(u: &Uniforms) -> (u8, u8) {
    if u.mode != 1 || u.key_height <= 0.0 {
        return (0, 127);
    }
    let first = (u.key_offset.min(255)) as u8;
    let last = ((u.key_offset + u.key_count.saturating_sub(1)).min(255)) as u8;
    if last < first {
        return (first, first);
    }
    let rows = u.row_count.max(1) as f32;
    let kh = u.key_height;
    let mut lo: Option<u8> = None;
    let mut hi: Option<u8> = None;
    for key in first..=last {
        let row_u32 = u.key_row(key);
        if row_u32 == crate::vertex::HIDDEN_LAYOUT_ROW {
            continue;
        }
        let row = row_u32 as f32;
        let visible = if u.orientation == 1 {
            let left = row * kh - u.scroll_x;
            left + kh >= 0.0 && left <= u.width
        } else {
            let top = (rows - 1.0 - row) * kh - u.scroll_y;
            top + kh >= 0.0 && top <= u.height
        };
        if visible {
            lo = Some(lo.map_or(key, |v: u8| v.min(key)));
            hi = Some(hi.map_or(key, |v: u8| v.max(key)));
        }
    }
    let Some((lo, hi)) = lo.zip(hi) else {
        return (first, first);
    };
    // 向上下各扩一个「可见键」作为粗剔除 padding（跳过隐藏键）。
    let pad_lo = (first..=lo)
        .rev()
        .find(|&k| !u.pr_key_hidden(k) && k < lo)
        .unwrap_or(lo)
        .max(first);
    let pad_hi = (hi..=last)
        .find(|&k| !u.pr_key_hidden(k) && k > hi)
        .unwrap_or(hi)
        .min(last);
    (pad_lo, pad_hi)
}
