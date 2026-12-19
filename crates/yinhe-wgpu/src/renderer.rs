//! Generic wgpu renderer for instanced rectangle drawing.
//!
//! Manages three pipelines sharing one uniform buffer:
//!   - **decor pipeline** (32B `DrawInstance`, `vs_main`): decor, grid, keyboard, cursor
//!   - **curve pipeline** (32B `CurveInstance`, `vs_main_curve`): automation SDF lines/curves
//!   - **note pipeline** (16B `NoteInstance`, `vs_main_note`): PR notes, AR notes, ghost notes
//!
//! With GPU compute cull enabled, notes are uploaded once to a persistent
//! buffer and culled on the GPU each frame instead of rebuilt on the CPU.
//!
//! Layers are stored in z-order; `draw` switches pipelines as needed when
//! traversing layers.

use std::sync::Arc;

use wgpu::*;

use yinhe_types::KEY_COUNT;

use crate::cull::CullState;
use crate::layer::{AnyLayer, LayerKind};
use crate::pipeline::RenderPipelineState;
use crate::resource::TrackedBuffer;
use crate::vertex::{
    CurveInstance, DrawInstance, NoteInstance, SelectionUniform, Uniforms, VelocityBarInstance,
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
    pub fn total_calls(&self) -> u32 {
        self.note_calls
            + self.summary_calls
            + self.args_calls
            + self.mask_calls
            + self.uniform_calls
    }
}

/// D 架构（局部候选工作区）诊断：分配次数、当前常驻/峰值字节、在途槽位与最近槽位字节。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CullWorkspaceStats {
    pub enabled: bool,
    pub allocations: u32,
    pub resident_bytes: u64,
    pub peak_bytes: u64,
    pub in_flight_slots: u32,
    pub last_slot_bytes: u64,
}

pub struct InstanceRenderer {
    device: Device,
    queue: Queue,
    render: RenderPipelineState,
    cached_uniforms: Option<Uniforms>,
    cached_track_colors: Option<Vec<[f32; 4]>>,
    cached_track_offsets: Option<Vec<f32>>,
    cached_row_heights: Option<Vec<f32>>,
    cached_selection: Option<SelectionUniform>,
    /// 排除表上传去重缓存。
    cached_exclude: Option<Vec<[u32; 2]>>,
    layers: Vec<AnyLayer>,
    pub(crate) cull: CullState,
    /// 最近一帧 PR 音符走的层：`Some(block_ticks)` = LOD 摘要档，
    /// `None` = 原始音符层（供状态栏显示当前 LOD 档位）。
    last_lod_block: Option<u32>,
    /// 是否启用 LOD 摘要（设置项）。false 时始终走原始音符层。
    lod_enabled: bool,
    /// PR 音名标签图集是否已由 UI 层上传（移动端保持 false）。
    note_label_atlas_ready: bool,
    /// AM 力度条 LOD 摘要（CPU 侧，随文档/编辑后台重建）。
    velocity_summary: Option<Arc<crate::automation::VelocitySummary>>,
    /// 最近一次构建的可见力度 marker（供命中测试，按绘制顺序存放）。
    velocity_markers: Vec<VelocityBarInstance>,
    /// 上一次 AM 力度层使用的选择指纹（选区变化时触发重画，不重建实例）。
    velocity_selection_hash: u64,
    /// 摘要对应的一致性键（revision ^ tv_hash）；与当前键不同则需重建。
    velocity_summary_revision: u64,
    /// 摘要内容世代：`velocity_summary` 的 Arc 实体每次变化 +1。
    /// AM 面板层缓存键必须包含它，否则后台摘要重建完成后（revision 未变）
    /// 层命中缓存不重建，力度条停在旧摘要（滞后一拍），直到视口移动等
    /// 其他 key 分量变化才刷新。
    velocity_summary_gen: u64,
    /// 后台摘要构建任务：`(接收端, 构建时的一致性键)`。进行中不重启（防抖）。
    velocity_rebuild: Option<(
        std::sync::mpsc::Receiver<Arc<crate::automation::VelocitySummary>>,
        u64,
    )>,
    upload_stats: GpuUploadStats,
    last_draw_calls: u32,
    last_draw_entries: u32,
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
        Self::new_with_caps_and_summary_blocks_workspace(
            device,
            queue,
            format,
            GpuCaps::default(),
            &crate::pianoroll::SUMMARY_BLOCK_TICKS,
            false,
        )
    }

    pub fn new_with_caps(
        device: Device,
        queue: Queue,
        format: TextureFormat,
        caps: GpuCaps,
    ) -> Self {
        Self::new_with_caps_and_summary_blocks_workspace(
            device,
            queue,
            format,
            caps,
            &crate::pianoroll::SUMMARY_BLOCK_TICKS,
            false,
        )
    }

    /// 基准/实验：用自定义保留档位创建渲染器；生产桌面默认仍取 `SUMMARY_BLOCK_TICKS`。
    pub fn new_with_summary_blocks(
        device: Device,
        queue: Queue,
        format: TextureFormat,
        summary_blocks: &[u32],
    ) -> Self {
        Self::new_with_caps_and_summary_blocks_workspace(
            device,
            queue,
            format,
            GpuCaps::default(),
            summary_blocks,
            false,
        )
    }

    /// D 架构实验/生产候选：全曲音符与保留档摘要常驻，可见索引/args 使用局部候选工作区。
    pub fn new_with_summary_blocks_and_workspace(
        device: Device,
        queue: Queue,
        format: TextureFormat,
        summary_blocks: &[u32],
        local_workspace: bool,
    ) -> Self {
        Self::new_with_caps_and_summary_blocks_workspace(
            device,
            queue,
            format,
            GpuCaps::default(),
            summary_blocks,
            local_workspace,
        )
    }

    /// 仅用于主实例渲染器切换到 D 工作区（必须在首次上传前调用；测试/评估用）。
    pub fn set_local_workspace_mode(&mut self, enabled: bool) {
        if self.cull.local_workspace_enabled() == enabled {
            return;
        }
        self.cull = CullState::new_with_caps_summary_blocks_workspace(
            &self.device,
            GpuCaps::default(),
            self.cull.summary_blocks(),
            enabled,
        );
        self.cull
            .set_uniform_buffer(self.render.uniform_buffer.inner());
        if !enabled {
            self.layers.clear();
        }
    }

    pub fn local_workspace_mode(&self) -> bool {
        self.cull.local_workspace_enabled()
    }

    /// D 架构实验开关：是否在显隐/优先级判定后跳过完全同几何重音。
    /// 须在首次上传前设置（基准/评估用）；默认随 local_workspace 开启。
    pub fn set_duplicate_compaction(&mut self, enabled: bool) {
        let was = self.cull.compact_active();
        self.cull.set_compact_duplicates(enabled);
        if was != self.cull.compact_active() {
            // 管线后续在首次上传时惰性构建；已在运行中切换时清空后重建状态。
            self.cull.clear_cull();
        }
    }

    pub fn duplicate_compaction_enabled(&self) -> bool {
        self.cull.compact_active()
    }

    pub fn cull_workspace_stats(&self) -> CullWorkspaceStats {
        let (allocations, resident_bytes, peak_bytes, in_flight_slots, last_slot_bytes) =
            self.cull.workspace().stats();
        CullWorkspaceStats {
            enabled: self.cull.local_workspace_enabled(),
            allocations,
            resident_bytes,
            peak_bytes,
            in_flight_slots,
            last_slot_bytes,
        }
    }

    fn new_with_caps_and_summary_blocks_workspace(
        device: Device,
        queue: Queue,
        format: TextureFormat,
        caps: GpuCaps,
        summary_blocks: &[u32],
        local_workspace: bool,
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
            let mut cull = CullState::new_with_caps_summary_blocks_workspace(
                &device,
                caps,
                summary_blocks,
                local_workspace,
            );
            let render = RenderPipelineState::new(
                &device,
                format,
                &render_shader,
                &cull.all_bind_group_layout,
            );
            cull.set_uniform_buffer(render.uniform_buffer.inner());

            Self {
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
                cull,
                last_lod_block: None,
                lod_enabled: true,
                note_label_atlas_ready: false,
                velocity_summary: None,
                velocity_summary_revision: 0,
                velocity_summary_gen: 0,
                velocity_rebuild: None,
                velocity_markers: Vec::new(),
                velocity_selection_hash: 0,
                upload_stats: GpuUploadStats::default(),
                last_draw_calls: 0,
                last_draw_entries: 0,
            }
        })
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

    /// 累计实际写入统计（基准/诊断）。调用方可取前后差值得到单帧写入。
    pub fn gpu_upload_stats(&self) -> GpuUploadStats {
        self.upload_stats
    }

    pub fn last_draw_calls(&self) -> u32 {
        self.last_draw_calls
    }

    /// 间接绘制条目数（multi_draw 内的 chunk 数之和）；非间接路径等于 draw calls。
    pub fn last_draw_entries(&self) -> u32 {
        self.last_draw_entries
    }

    /// 最近一次 dispatch 的候选 chunk 容量（chunk*256，近似候选槽位）。只在 cull 路径有效。
    pub fn last_dispatched_candidate_capacity(&self) -> u32 {
        self.cull.last_dispatched_chunks().saturating_mul(256)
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
    pub fn upload_selection_exclude(&mut self, table: &[[u32; 2]]) {
        if self.cached_exclude.as_deref() == Some(table) {
            return;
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
        }
        if !table.is_empty() {
            self.queue
                .write_buffer(&self.render.exclude_buffer, 0, bytemuck::cast_slice(table));
        }
        self.cached_exclude = Some(table.to_vec());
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
    pub fn ensure_layer(&mut self, index: usize, kind: LayerKind) {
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
    pub fn upload_owned_notes(&mut self, index: usize, key: u64, notes: Vec<NoteInstance>) {
        self.ensure_layer(index, LayerKind::Note);
        if let AnyLayer::Note(slot) = &mut self.layers[index] {
            slot.upload_owned(&self.device, &self.queue, key, notes);
        }
    }

    /// 最近一次 `Note` 图层上传的实际差分写入统计（实例数/准备字节/write_buffer 字节和次数）。
    pub fn note_layer_upload_stats(&self, index: usize) -> Option<crate::layer::LayerUploadStats> {
        match self.layers.get(index)? {
            AnyLayer::Note(slot) => Some(slot.upload_stats()),
            _ => None,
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

    /// 增量应用一批按 key 合并的音符变化（原始层分段替换 + 全部摘要档段级更新）。
    ///
    /// 调用方需保证 GPU cull 已就绪且 `hidden_notes` 为空；失败返回 false，
    /// 调用方应回退全量上传。成功时按 `revisions` 更新受影响 key 的已上传修订。
    pub fn try_incremental_edit_upload(
        &mut self,
        midi_src: &dyn yinhe_types::NoteSource,
        track_visible: &[bool],
        edits: &[IncrementalKeyEdit],
        revisions: &[u64; KEY_COUNT],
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
            self.cull.uploaded_key_revisions[edit.key as usize] = revisions[edit.key as usize];
        }
        true
    }

    /// Upload ALL note instances to the persistent GPU buffer for compute cull.
    /// Call this once on MIDI load/change, NOT every frame.
    /// Also records per-key offsets and revisions for future incremental uploads.
    pub fn upload_all_notes_for_cull(
        &mut self,
        notes: &[NoteInstance],
        per_key_offsets: &[u32; KEY_COUNT + 1],
        key_revisions: &[u64; KEY_COUNT],
    ) {
        if let Err(e) = self.cull.upload_all_notes(
            &self.device,
            &self.queue,
            &self.render.uniform_buffer,
            notes,
            per_key_offsets,
            key_revisions,
        ) {
            tracing::error!("[cull] 全量上传音符失败（显存预算不足，已降级跳过）：{e}");
        } else {
            let mut calls = 0u32;
            for key in 0..KEY_COUNT {
                if per_key_offsets[key + 1] > per_key_offsets[key] {
                    calls += 1;
                }
            }
            self.upload_stats.note_bytes +=
                notes.len() as u64 * std::mem::size_of::<NoteInstance>() as u64;
            self.upload_stats.note_calls += calls;
        }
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
        self.cull.uploaded_key_revisions[key as usize] = revision;
        true
    }

    /// Get the uploaded key revisions for comparison with model.
    pub fn uploaded_key_revisions(&self) -> &[u64; KEY_COUNT] {
        &self.cull.uploaded_key_revisions
    }

    /// Upload all LOD summary levels. `summaries[i]` corresponds to
    /// `pianoroll::SUMMARY_BLOCK_TICKS[i]`. Small data (a few MB); called on
    /// MIDI load / full rebuild alongside `upload_all_notes_for_cull`.
    pub fn upload_summary_for_cull(
        &mut self,
        summaries: &[(Vec<NoteInstance>, [u32; KEY_COUNT + 1])],
    ) {
        if let Err(e) = self.cull.upload_summary_all(
            &self.device,
            &self.queue,
            &self.render.uniform_buffer,
            summaries,
        ) {
            tracing::error!("[cull] 摘要全量上传失败（显存预算不足，已降级跳过）：{e}");
        } else {
            for (notes, offsets) in summaries {
                let mut calls = 0u32;
                for key in 0..KEY_COUNT {
                    if offsets[key + 1] > offsets[key] {
                        calls += 1;
                    }
                }
                self.upload_stats.summary_bytes +=
                    notes.len() as u64 * std::mem::size_of::<NoteInstance>() as u64;
                self.upload_stats.summary_calls += calls;
            }
        }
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

    /// 当前渲染器保留的摘要档位块宽（默认 `SUMMARY_BLOCK_TICKS`）。
    pub fn summary_blocks(&self) -> &[u32] {
        self.cull.summary_blocks()
    }

    /// 开始一次按 key 流式上传：先释放旧原始/摘要资源，避免新旧两份并存。
    pub fn begin_streaming_cull_upload(&mut self) {
        self.clear_cull();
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
            self.cull.uploaded_key_revisions[key as usize] = revision;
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

    /// 提交并等待本轮流式上传已写数据真正上屏可用，限制在途 staging。
    pub fn flush_cull_stream_writes(&mut self) {
        self.queue.submit([]);
        if let Err(e) = self.device.poll(wgpu::PollType::wait_indefinitely()) {
            tracing::error!("[cull] 流式上传等待 GPU 失败：{e}");
        }
    }

    /// Whether GPU compute cull is ready (all notes have been uploaded).
    pub fn cull_ready(&self) -> bool {
        self.cull.is_ready()
    }

    /// Test/bench 专用：暴露渲染管线状态（draw args 缩放实验用）。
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
            self.clear_cull();
        } else {
            // 关闭时释放全部摘要档位显存，原始层不动。
            self.cull.clear_summaries();
        }
    }

    /// AM 力度条摘要：按 ppu 缩小时 `prepare_automation` 用它切片生成 bar。
    pub fn velocity_summary(&self) -> Option<Arc<crate::automation::VelocitySummary>> {
        self.velocity_summary.clone()
    }

    /// 保存最近一帧可见力度 marker（按绘制顺序，末尾最上层），供命中测试。
    pub fn set_velocity_markers(&mut self, markers: Vec<VelocityBarInstance>) {
        self.velocity_markers = markers;
    }

    /// 最近一帧可见力度 marker。
    pub fn velocity_markers(&self) -> &[VelocityBarInstance] {
        &self.velocity_markers
    }

    /// 上一次 AM 力度层使用的选择指纹。
    pub fn velocity_selection_hash(&self) -> u64 {
        self.velocity_selection_hash
    }

    pub fn set_velocity_selection_hash(&mut self, hash: u64) {
        self.velocity_selection_hash = hash;
    }

    /// 摘要内容世代（Arc 实体变化即 +1）。上层把它混入 GPU 层缓存键，
    /// 保证后台摘要重建完成后力度条层会重建（不依赖 revision 变化）。
    pub fn velocity_summary_gen(&self) -> u64 {
        self.velocity_summary_gen
    }

    /// 当前摘要对应的 `vs_key`（`revision ^ visible_hash`）。
    /// 异步重建期间仍是旧值；上层据此判断摘要是否已跟上最新文档。
    pub fn velocity_summary_revision(&self) -> u64 {
        self.velocity_summary_revision
    }

    /// 替换摘要并维护世代计数：Arc 实体变化时 +1。
    fn replace_velocity_summary(
        &mut self,
        summary: Option<Arc<crate::automation::VelocitySummary>>,
    ) {
        let changed = match (&self.velocity_summary, &summary) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
        if changed {
            self.velocity_summary_gen = self.velocity_summary_gen.wrapping_add(1);
        }
        self.velocity_summary = summary;
    }

    /// 共享另一实例的力度条摘要（AM 面板用独立 renderer，只读不重建）。
    pub fn set_velocity_summary_shared(
        &mut self,
        summary: Option<Arc<crate::automation::VelocitySummary>>,
    ) {
        self.replace_velocity_summary(summary);
    }

    /// 文档替换时清空力度条摘要与进行中的后台任务。
    /// 旧文档的摘要不能用于新文档，否则 AM 会闪一帧旧数据。
    pub fn clear_velocity_summary(&mut self) {
        self.replace_velocity_summary(None);
        self.velocity_summary_revision = 0;
        self.velocity_rebuild = None;
    }

    /// 推进 AM 力度条摘要的后台构建：先收集已完成的结果，再按需启动新任务。
    ///
    /// `vs_key` = revision ^ tv_hash（hash 由调用方算）。编辑或切轨会让摘要
    /// 过期；任务进行中不重启（防抖），完成后若键再变化则下一帧再启动。
    /// 放入口而非由 UI 层管理，避免穿透多级参数链。
    pub fn poll_velocity_summary(
        &mut self,
        midi: Option<&Arc<yinhe_core::YinModel>>,
        track_visible: &[bool],
        vs_key: u64,
    ) {
        if let Some((rx, _)) = self.velocity_rebuild.as_ref() {
            match rx.try_recv() {
                Ok(summary) => {
                    let key = self.velocity_rebuild.take().map(|(_, k)| k).unwrap_or(0);
                    self.replace_velocity_summary(Some(summary));
                    self.velocity_summary_revision = key;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.velocity_rebuild = None;
                }
            }
        }
        if self.velocity_rebuild.is_none()
            && self.velocity_summary_revision != vs_key
            && let Some(model) = midi
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let model = Arc::clone(model);
            let track_visible = track_visible.to_vec();
            let spawned = std::thread::Builder::new()
                .name("yinhe-velocity-summary".into())
                .stack_size(8 * 1024 * 1024)
                .spawn(move || {
                    let summary = Arc::new(crate::automation::VelocitySummary::build(
                        model.as_ref(),
                        &track_visible,
                    ));
                    let _ = tx.send(summary);
                });
            if spawned.is_ok() {
                self.velocity_rebuild = Some((rx, vs_key));
            }
        }
    }

    /// Drop all per-key GPU cull buffers and reset tracking so the next render
    /// treats the document as fresh (forces full upload on the next frame).
    ///
    /// Call when the active document changes (close / switch / new project) so
    /// note buffers from the previous document don't leak into the next render.
    pub fn clear_cull(&mut self) {
        self.cull.clear_cull();
        self.replace_velocity_summary(None);
        self.velocity_summary_revision = 0;
        self.velocity_rebuild = None;
    }

    /// Draw all layers into the given render target.
    /// Uses GPU compute cull for note layers if available, otherwise falls back
    /// to CPU-built layer data.
    pub fn draw(
        &mut self,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        width: u32,
        height: u32,
    ) {
        log::debug!(
            "[draw] enter cull_ready={} layers={}",
            self.cull.is_ready(),
            self.layers.len()
        );
        self.last_lod_block = None;
        self.last_draw_calls = 0;
        self.last_draw_entries = 0;
        if self.cull.is_ready() {
            self.draw_with_cull_mode(target, width, height, true, true);
        } else {
            let (calls, entries) = self.draw_legacy(encoder, target, width, height);
            self.last_draw_calls = calls;
            self.last_draw_entries = entries;
        }
    }

    /// 基准/实验原型专用：只绘制 cull 后的音符层，不画静态层、不强制清屏。
    /// 允许把多个局部驻留块的 cull 结果叠进同一目标（同一格式、同 pipeline）。
    /// 生产路径继续只调用 `draw`。
    pub fn draw_culled_notes_overlay(
        &mut self,
        target: &TextureView,
        width: u32,
        height: u32,
        clear: bool,
    ) {
        self.last_lod_block = None;
        self.last_draw_calls = 0;
        self.last_draw_entries = 0;
        if self.cull.is_ready() {
            self.draw_with_cull_mode(target, width, height, clear, false);
            return;
        }
        if !clear {
            return;
        }
        // 空块：仅清屏（无 draw call）。
        let mut enc = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor::default());
        let pass = crate::util::begin_pianoroll_pass_clear(
            &mut enc,
            target,
            &self.render.pipeline,
            &self.render.bind_group,
            width,
            height,
            true,
        );
        drop(pass);
        self.queue.submit([enc.finish()]);
    }

    /// 基准/实验原型专用：直接绘制 Note 层（不含静态层），可选清屏/叠加。
    /// 与 `draw_culled_notes_overlay` 对称，供局部块直接绘制原型按块顺序组合。
    pub fn draw_note_layers_overlay(
        &mut self,
        target: &TextureView,
        width: u32,
        height: u32,
        clear: bool,
    ) {
        let mut enc = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor::default());
        let mut pass = crate::util::begin_pianoroll_pass_clear(
            &mut enc,
            target,
            &self.render.pipeline,
            &self.render.bind_group,
            width,
            height,
            clear,
        );
        let mut calls = 0u32;
        for layer in &self.layers {
            if layer.kind() == LayerKind::Note {
                pass.set_pipeline(&self.render.note_direct_pipeline);
                calls += layer.draw(&mut pass, 0, Some(&self.render.index_buffer));
            }
        }
        drop(pass);
        self.queue.submit([enc.finish()]);
        self.last_draw_calls = calls;
        self.last_draw_entries = calls;
    }

    /// Draw decor → velocity → curve layers (shared by both draw paths).
    /// Notes are handled separately by each path (legacy: CPU-built note layers;
    /// cull: GPU compute culled notes + ghost layer).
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
        &self,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        width: u32,
        height: u32,
    ) -> (u32, u32) {
        let mut pass = crate::util::begin_pianoroll_pass(
            encoder,
            target,
            &self.render.pipeline,
            &self.render.bind_group,
            width,
            height,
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
        (calls, entries)
    }

    /// Compute the visible key range from cached uniforms (PR mode only).
    /// Returns `(lo, hi)` inclusive. For non-PR modes, returns `(0, 127)` since
    /// the Y position depends on both key and track (can't skip by key alone).
    ///
    /// Adds 1 key of padding on each side to handle notes whose top/bottom edge
    /// peeks into the viewport due to sub-pixel rounding.
    fn visible_key_range(&self) -> (u8, u8) {
        let u = match &self.cached_uniforms {
            Some(u) => u,
            None => return (0, 127),
        };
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

    /// GPU compute cull draw: dispatch cull pass, then draw layers.
    ///
    /// Z-order: decor (bg + grid) → velocity bars → curve (automation) → culled notes → ghost notes.
    fn draw_with_cull_mode(
        &mut self,
        target: &TextureView,
        width: u32,
        height: u32,
        clear: bool,
        draw_static: bool,
    ) {
        tracing::debug!(
            "[cull-draw] is_ready={} cached_scroll_x={:?} cached_ppu={:?} cached_mode={:?}",
            self.cull.is_ready(),
            self.cached_uniforms.as_ref().map(|u| u.scroll_x),
            self.cached_uniforms.as_ref().map(|u| u.pixels_per_tick),
            self.cached_uniforms.as_ref().map(|u| u.mode),
        );
        let (key_lo, key_hi) = self.visible_key_range();
        let uniforms = self.cached_uniforms.unwrap_or_default();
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
                let executed = self.cull.dispatch_summary(
                    &mut enc,
                    &self.queue,
                    key_lo,
                    key_hi,
                    level,
                    &uniforms,
                );
                if executed {
                    self.upload_stats.args_bytes += (KEY_COUNT * 64 * 4) as u64;
                    self.upload_stats.args_calls += 1;
                }
                let mut pass = crate::util::begin_pianoroll_pass_clear(
                    &mut enc,
                    target,
                    &self.render.pipeline,
                    &self.render.bind_group,
                    width,
                    height,
                    clear,
                );
                if draw_static {
                    let (c, e) = self.draw_static_layers(&mut pass);
                    calls += c;
                    entries += e;
                }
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
                if draw_static
                    && let Some(ghost) = self.layers.iter().rfind(|l| l.kind() == LayerKind::Note)
                {
                    pass.set_pipeline(&self.render.note_direct_pipeline);
                    let n = ghost.draw(&mut pass, 0, Some(&self.render.index_buffer));
                    calls += n;
                    entries += n;
                }
                drop(pass);
                self.queue.submit([enc.finish()]);
                self.cull.workspace().frame_submitted(&self.queue);
                self.last_draw_calls = calls;
                self.last_draw_entries = entries;
                return;
            }
            self.last_lod_block = None;
            // 单 encoder：compute cull → render pass，GPU 内 barrier，无 CPU 同步
            let executed =
                self.cull
                    .dispatch_cull(&mut enc, &self.queue, key_lo, key_hi, &uniforms);
            if executed {
                self.upload_stats.args_bytes += (KEY_COUNT * 64 * 4) as u64;
                self.upload_stats.args_calls += 1;
            }
            let mut pass = crate::util::begin_pianoroll_pass_clear(
                &mut enc,
                target,
                &self.render.pipeline,
                &self.render.bind_group,
                width,
                height,
                clear,
            );
            if draw_static {
                let (c, e) = self.draw_static_layers(&mut pass);
                calls += c;
                entries += e;
            }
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
            if draw_static
                && let Some(ghost) = self.layers.iter().rfind(|l| l.kind() == LayerKind::Note)
            {
                pass.set_pipeline(&self.render.note_direct_pipeline);
                let n = ghost.draw(&mut pass, 0, Some(&self.render.index_buffer));
                calls += n;
                entries += n;
            }
            drop(pass);
            self.queue.submit([enc.finish()]);
            self.cull.workspace().frame_submitted(&self.queue);
            self.last_draw_calls = calls;
            self.last_draw_entries = entries;
            return;
        }
        // Adreno 分支：compute 单独提交后同步读回，再渲染
        let mut calls = 0u32;
        let mut entries = 0u32;
        let mut enc = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor::default());
        let executed = self
            .cull
            .dispatch_cull(&mut enc, &self.queue, key_lo, key_hi, &uniforms);
        if executed {
            self.upload_stats.args_bytes += (KEY_COUNT * 64 * 4) as u64;
            self.upload_stats.args_calls += 1;
            self.queue.submit([enc.finish()]);
            self.cull.readback_args_to_cpu(&self.device, &self.queue);
        }

        let mut enc2 = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor::default());
        let mut pass = crate::util::begin_pianoroll_pass_clear(
            &mut enc2,
            target,
            &self.render.pipeline,
            &self.render.bind_group,
            width,
            height,
            clear,
        );

        if draw_static {
            let (c, e) = self.draw_static_layers(&mut pass);
            calls += c;
            entries += e;
        }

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

        if draw_static
            && let Some(ghost) = self.layers.iter().rfind(|l| l.kind() == LayerKind::Note)
        {
            pass.set_pipeline(&self.render.note_direct_pipeline);
            let n = ghost.draw(&mut pass, 0, Some(&self.render.index_buffer));
            calls += n;
            entries += n;
        }
        drop(pass);
        self.queue.submit([enc2.finish()]);
        self.cull.workspace().frame_submitted(&self.queue);
        self.last_draw_calls = calls;
        self.last_draw_entries = entries;
    }

    /// 当前 GPU 主题（从全局读取，随用户主题切换自动更新）。
    pub fn theme(&self) -> yinhe_theme::GpuTheme {
        yinhe_theme::current_gpu_theme()
    }
}
