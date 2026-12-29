use wgpu::*;

use crate::note_label::NOTE_LABEL_METRIC_VECS;
use crate::resource::{TrackedBuffer, TrackedTexture};
use crate::vertex::{
    CurveInstance, DrawInstance, NoteInstance, SelectionUniform, Uniforms, VelocityBarInstance,
    VelocityGhostInstance,
};

/// 参考（PR 离屏）渲染通道统一深度格式。
pub(crate) const PR_DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

fn depth_always() -> Option<DepthStencilState> {
    Some(DepthStencilState {
        format: PR_DEPTH_FORMAT,
        depth_write_enabled: Some(false),
        depth_compare: Some(CompareFunction::Always),
        stencil: StencilState::default(),
        bias: DepthBiasState::default(),
    })
}

fn depth_less_equal_write() -> Option<DepthStencilState> {
    Some(DepthStencilState {
        format: PR_DEPTH_FORMAT,
        depth_write_enabled: Some(true),
        depth_compare: Some(CompareFunction::LessEqual),
        stencil: StencilState::default(),
        bias: DepthBiasState::default(),
    })
}

fn depth_clear_write() -> Option<DepthStencilState> {
    Some(DepthStencilState {
        format: PR_DEPTH_FORMAT,
        depth_write_enabled: Some(true),
        depth_compare: Some(CompareFunction::Always),
        stencil: StencilState::default(),
        bias: DepthBiasState::default(),
    })
}

/// Owns the render pipelines and their shared uniform buffers / bind group.
///
/// Five pipelines share the uniform buffer, track-colors buffer, selection
/// buffer, and bind group:
///   - `pipeline`: decor pipeline (32-byte `DrawInstance` vertex layout, `vs_main`)
///   - `note_pipeline`: GPU-cull note pipeline (4-byte u32 index vertex layout,
///     `vs_main_note` — indirect-reads `all_instances` via @group(1) = cull bind group)
///   - `note_direct_pipeline`: CPU-built note pipeline (12-byte `NoteInstance`
///     vertex layout, `vs_main_note_direct` — ghost notes / legacy draw)
///   - `velocity_pipeline`: velocity bar pipeline (16-byte `VelocityBarInstance` vertex
///     layout, `vs_main_velocity` — unified border-based mode)
///   - `curve_pipeline`: automation curve pipeline (32-byte `CurveInstance` vertex layout,
///     `vs_main_curve`/`fs_main_curve` — per-pixel SDF line/curve)
///   - `curve_overlay_pipeline`: 折叠自动化预览叠加层（同 `CurveInstance` 布局，
///     `fs_main_curve_premul` + Max 混合 — 整层 alpha 固定，重叠不加深）
pub struct RenderPipelineState {
    pub pipeline: RenderPipeline,
    pub note_pipeline: RenderPipeline,
    pub note_direct_pipeline: RenderPipeline,
    /// 最终合成即时叠加层：复用 `note_direct_pipeline` 的 shader/顶点布局，
    /// 但不依赖深度附件并启用标准 alpha 混合（绘制到 egui 最终画面）。
    pub immediate_note_pipeline: RenderPipeline,
    /// 即时力度预览管线：AM 拖动 Ghost 合成到最终画面，不写底图、无深度附件。
    pub immediate_velocity_pipeline: RenderPipeline,
    pub velocity_pipeline: RenderPipeline,
    pub curve_pipeline: RenderPipeline,
    /// 折叠自动化预览叠加层：同 `curve_pipeline` 的 SDF 曲线，但预乘 alpha +
    /// Max 混合，使整层 alpha 固定（重叠不加深），且可画在音符层之下。
    pub curve_overlay_pipeline: RenderPipeline,
    /// 单纹理局部区域透明清除管线（Load 渲染通道内按视口/剪刀清透明）。
    pub clear_pipeline: RenderPipeline,
    pub uniform_buffer: TrackedBuffer,
    /// 即时叠加层独立 uniforms，避免被后台渐进批次覆盖共享 uniform buffer。
    pub immediate_uniform_buffer: TrackedBuffer,
    pub track_colors_buffer: TrackedBuffer,
    /// Current capacity (in vec4 entries) of `track_colors_buffer`.
    pub track_colors_capacity: u32,
    /// AR 模式下每个音轨主行的 y 偏移表（f32 数组，shader binding 3）。
    pub track_offsets_buffer: TrackedBuffer,
    /// Current capacity (in f32 entries) of `track_offsets_buffer`.
    pub track_offsets_capacity: u32,
    /// AR 模式下每行的行高表（f32 数组，shader binding 5）。
    /// 轨道 AR 上传全 `lane_height`；通道 AR 上传每行实际行高（展开的
    /// 通道合并行变窄），shader 按行高压缩音符 key 空间。
    pub row_heights_buffer: TrackedBuffer,
    /// Current capacity (in f32 entries) of `row_heights_buffer`.
    pub row_heights_capacity: u32,
    pub selection_buffer: TrackedBuffer,
    /// 选中高亮排除表（成员态「矩形内非成员」键，`array<vec2<u32>>`，binding 4）。
    pub exclude_buffer: TrackedBuffer,
    /// `exclude_buffer` 当前容量（vec2<u32> 项数）。
    pub exclude_capacity: u32,
    /// PR 音名标签图集（R8 覆盖率；默认 1×1 占位，桌面 UI 上传后替换）。
    pub label_atlas: TrackedTexture,
    pub label_atlas_view: TextureView,
    /// 时间戳收尾标记管线：零颜色写掩码，不修改目标像素，仅用于触发
    /// Metal startOfVertex 时间戳采样。
    pub timestamp_pipeline: RenderPipeline,
    pub label_sampler: Sampler,
    /// 每个 key 2 个 vec4 的音名墨迹尺寸/UV 度量。
    pub label_metrics_buffer: TrackedBuffer,
    pub bind_group: BindGroup,
    pub immediate_bind_group: BindGroup,
    pub bind_group_layout: BindGroupLayout,
    /// 共享 index buffer：矩形四角 [0,1,2, 1,3,2]（0=TL,1=TR,2=BL,3=BR）。
    /// note / velocity pipeline 以 4 顶点 + 此 index 绘制（顶点 -33%）。
    pub index_buffer: TrackedBuffer,
}

impl RenderPipelineState {
    pub fn new(
        device: &Device,
        format: TextureFormat,
        render_shader: &ShaderModule,
        all_bind_group_layout: &BindGroupLayout,
    ) -> Self {
        // 目标附着为 sRGB 时，着色器把 sRGB 颜色分量转为线性再输出，
        // 避免硬件二次编码导致整体变淡（与 egui/调色板显示值一致）。
        let srgb_constants = [("SRGB_TARGET", if format.is_srgb() { 1.0 } else { 0.0 })];
        let compilation_options = || PipelineCompilationOptions {
            constants: &srgb_constants,
            ..PipelineCompilationOptions::default()
        };

        // Main uniforms buffer
        let uniform_size = std::mem::size_of::<Uniforms>() as u64;
        let uniform_buffer = TrackedBuffer::new(
            device,
            &BufferDescriptor {
                label: Some("uniforms"),
                size: uniform_size,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        );
        let immediate_uniform_buffer = TrackedBuffer::new(
            device,
            &BufferDescriptor {
                label: Some("immediate_overlay_uniforms"),
                size: uniform_size,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        );

        // Track colors buffer — dynamically sized to actual track count.
        // Start with 1 entry (16B); grows on demand via `ensure_track_colors_capacity`.
        // Bound as a read-only storage buffer (runtime-sized array in WGSL).
        let track_colors_size = 16; // 1 × vec4<f32>
        let track_colors_buffer = TrackedBuffer::new(
            device,
            &BufferDescriptor {
                label: Some("track_colors"),
                size: track_colors_size,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        );

        // Track offsets buffer（AR 每轨主行 y 偏移）——初始 4 个 f32（16B），
        // 随轨道数按需增长，见 renderer.rs ensure_track_offsets_capacity。
        let track_offsets_size = 16; // 4 × f32
        let track_offsets_buffer = TrackedBuffer::new(
            device,
            &BufferDescriptor {
                label: Some("track_offsets"),
                size: track_offsets_size,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        );

        // Row heights buffer（AR 每行行高；通道 AR 的窄合并行依赖它）——
        // 初始 4 个 f32（16B），随行数按需增长，见 renderer.rs
        // ensure_row_heights_capacity。
        let row_heights_buffer = TrackedBuffer::new(
            device,
            &BufferDescriptor {
                label: Some("row_heights"),
                size: 16, // 4 × f32
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        );

        // Selection rects buffer
        let selection_size = std::mem::size_of::<SelectionUniform>() as u64;
        let selection_buffer = TrackedBuffer::new(
            device,
            &BufferDescriptor {
                label: Some("selection"),
                size: selection_size,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        );

        // 排除表 buffer（初始容量 16 项，按需扩容重建 bind group）
        let exclude_capacity = 16u32;
        let exclude_buffer = TrackedBuffer::new(
            device,
            &BufferDescriptor {
                label: Some("selection_exclude"),
                size: (exclude_capacity as u64) * 8,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        );

        // 音名标签：默认 1×1 透明占位图集 + 采样器 + 度量 buffer。
        // 移动端/未启用时 uniform 关闭，不会采样；桌面 UI 上传后替换。
        let label_atlas = TrackedTexture::new(
            device,
            &TextureDescriptor {
                label: Some("note_label_atlas_placeholder"),
                size: Extent3d {
                    width: 1,
                    height: 1,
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
        let label_atlas_view = label_atlas.create_view(&TextureViewDescriptor::default());
        let label_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("note_label_sampler"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            address_mode_w: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let label_metrics_buffer = TrackedBuffer::new(
            device,
            &BufferDescriptor {
                label: Some("note_label_metrics"),
                size: (NOTE_LABEL_METRIC_VECS * std::mem::size_of::<[f32; 4]>()) as u64,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        );

        let bind_group_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("render_bind_group_layout"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 4,
                    visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 5,
                    visibility: ShaderStages::VERTEX,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 6,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 7,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 8,
                    visibility: ShaderStages::VERTEX,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let bind_group = create_render_bind_group(
            device,
            &bind_group_layout,
            &uniform_buffer,
            &track_colors_buffer,
            &selection_buffer,
            &track_offsets_buffer,
            &exclude_buffer,
            &row_heights_buffer,
            &label_atlas_view,
            &label_sampler,
            &label_metrics_buffer,
        );
        let immediate_bind_group = create_render_bind_group(
            device,
            &bind_group_layout,
            &immediate_uniform_buffer,
            &track_colors_buffer,
            &selection_buffer,
            &track_offsets_buffer,
            &exclude_buffer,
            &row_heights_buffer,
            &label_atlas_view,
            &label_sampler,
            &label_metrics_buffer,
        );

        // 共享 index buffer：两个三角形共享矩形四角。
        // 顶点顺序与 shader 的 pos/uv 数组一致（0=TL, 1=TR, 2=BL, 3=BR）。
        let index_buffer = TrackedBuffer::new(
            device,
            &BufferDescriptor {
                label: Some("shared_index_buffer"),
                size: 6 * std::mem::size_of::<u32>() as u64,
                usage: BufferUsages::INDEX | BufferUsages::COPY_DST,
                mapped_at_creation: true,
            },
        );
        {
            let idx: [u32; 6] = [0, 1, 2, 1, 3, 2];
            let Ok(mut mapped) = index_buffer.slice(..).get_mapped_range_mut() else {
                // mapped_at_creation buffer 映射失败 = 设备不可用，无法继续渲染
                panic!("index buffer not mappable at creation");
            };
            mapped.copy_from_slice(bytemuck::cast_slice(&idx));
        }
        index_buffer.unmap();

        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("pipeline_layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        // GPU-cull note pipeline layout: group 0 = shared render bind group
        // (uniform/track_colors/selection), group 1 = per-key all_instances
        // bind group so the vertex shader can indirect-read the full
        // NoteInstance from the 4-byte visible index.
        let cull_note_pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("cull_note_pipeline_layout"),
            bind_group_layouts: &[Some(&bind_group_layout), Some(all_bind_group_layout)],
            immediate_size: 0,
        });

        // Decor pipeline: 32-byte DrawInstance vertex layout
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("decor_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: render_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: std::mem::size_of::<DrawInstance>() as u64,
                    step_mode: VertexStepMode::Instance,
                    attributes: &vertex_attr_array![
                        0 => Float32x4,
                        1 => Uint32x4,
                    ],
                })],
                compilation_options: compilation_options(),
            },
            fragment: Some(FragmentState {
                module: render_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: compilation_options(),
            }),
            primitive: PrimitiveState {
                topology: PrimitiveTopology::TriangleList,
                ..PrimitiveState::default()
            },
            depth_stencil: depth_always(),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // GPU-cull note pipeline: 4-byte u32 index vertex layout, indirect-reads
        // all_instances via @group(1). Shares uniforms/bind group.
        // 音符全不透明（硬边，无 AA），关闭混合避免 0.5 缝隙透底 + 省 ROP。
        let note_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("note_pipeline"),
            layout: Some(&cull_note_pipeline_layout),
            vertex: VertexState {
                module: render_shader,
                entry_point: Some("vs_main_note"),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: std::mem::size_of::<u32>() as u64,
                    step_mode: VertexStepMode::Instance,
                    attributes: &vertex_attr_array![0 => Uint32],
                })],
                compilation_options: compilation_options(),
            },
            fragment: Some(FragmentState {
                module: render_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: compilation_options(),
            }),
            primitive: PrimitiveState {
                topology: PrimitiveTopology::TriangleList,
                ..PrimitiveState::default()
            },
            depth_stencil: depth_less_equal_write(),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Direct note pipeline: 12-byte NoteInstance vertex layout (ghost notes,
        // legacy CPU-built note layers). Same vertex math, no index indirection.
        let note_direct_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("note_direct_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: render_shader,
                entry_point: Some("vs_main_note_direct"),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: std::mem::size_of::<NoteInstance>() as u64,
                    step_mode: VertexStepMode::Instance,
                    attributes: &vertex_attr_array![
                        0 => Uint32x3,
                    ],
                })],
                compilation_options: compilation_options(),
            },
            fragment: Some(FragmentState {
                module: render_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: compilation_options(),
            }),
            primitive: PrimitiveState {
                topology: PrimitiveTopology::TriangleList,
                ..PrimitiveState::default()
            },
            depth_stencil: depth_always(),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // 即时叠加 Note 管线：与 note_direct_pipeline 相同 shader/顶点布局，
        // 用于 egui 最终合成 pass（无深度附件）并做标准 alpha 混合。
        let immediate_note_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("immediate_note_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: render_shader,
                entry_point: Some("vs_main_note_direct"),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: std::mem::size_of::<NoteInstance>() as u64,
                    step_mode: VertexStepMode::Instance,
                    attributes: &vertex_attr_array![0 => Uint32x3],
                })],
                compilation_options: compilation_options(),
            },
            fragment: Some(FragmentState {
                module: render_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: compilation_options(),
            }),
            primitive: PrimitiveState {
                topology: PrimitiveTopology::TriangleList,
                ..PrimitiveState::default()
            },
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // 即时力度预览管线：AM 拖动 Ghost 使用独立实例/着色器，无深度附件，
        // 复用即时 uniforms/bind group 与共享 index buffer 绘制到最终画面。
        let immediate_velocity_pipeline =
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("immediate_velocity_pipeline"),
                layout: Some(&pipeline_layout),
                vertex: VertexState {
                    module: render_shader,
                    entry_point: Some("vs_main_velocity_ghost"),
                    buffers: &[Some(VertexBufferLayout {
                        array_stride: std::mem::size_of::<VelocityGhostInstance>() as u64,
                        step_mode: VertexStepMode::Instance,
                        attributes: &vertex_attr_array![
                            0 => Float32x2,
                            1 => Float32x2,
                            2 => Float32,
                            3 => Uint32,
                            4 => Uint32,
                            5 => Uint32,
                        ],
                    })],
                    compilation_options: compilation_options(),
                },
                fragment: Some(FragmentState {
                    module: render_shader,
                    entry_point: Some("fs_main_velocity_ghost"),
                    targets: &[Some(ColorTargetState {
                        format,
                        blend: Some(BlendState::ALPHA_BLENDING),
                        write_mask: ColorWrites::ALL,
                    })],
                    compilation_options: compilation_options(),
                }),
                primitive: PrimitiveState {
                    topology: PrimitiveTopology::TriangleList,
                    ..PrimitiveState::default()
                },
                depth_stencil: None,
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        // Curve pipeline: 28-byte CurveInstance vertex layout, shares uniforms/bind group.
        // Renders automation segments as per-pixel SDF lines / anchors.
        // Bézier curves are flattened into a polyline of line instances on the CPU.
        // 局部透明清除：仅把当前 viewport/scissor 区域清成透明，保留目标其他区域。
        let clear_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("clear_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: render_shader,
                entry_point: Some("vs_clear"),
                buffers: &[],
                compilation_options: compilation_options(),
            },
            fragment: Some(FragmentState {
                module: render_shader,
                entry_point: Some("fs_clear"),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: compilation_options(),
            }),
            primitive: PrimitiveState {
                topology: PrimitiveTopology::TriangleList,
                ..PrimitiveState::default()
            },
            depth_stencil: depth_clear_write(),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let timestamp_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("timestamp_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: render_shader,
                entry_point: Some("vs_clear"),
                buffers: &[],
                compilation_options: compilation_options(),
            },
            fragment: Some(FragmentState {
                module: render_shader,
                entry_point: Some("fs_clear"),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: None,
                    write_mask: ColorWrites::empty(),
                })],
                compilation_options: compilation_options(),
            }),
            primitive: PrimitiveState {
                topology: PrimitiveTopology::TriangleList,
                ..PrimitiveState::default()
            },
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let curve_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("curve_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: render_shader,
                entry_point: Some("vs_main_curve"),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: std::mem::size_of::<CurveInstance>() as u64,
                    step_mode: VertexStepMode::Instance,
                    attributes: &vertex_attr_array![
                        0 => Float32x4,  // endp (x1, y1, x2, y2) 或世界坐标 @ offset 0
                        1 => Float32,    // thickness @ offset 16
                        2 => Uint32,     // rgba_packed @ offset 20
                        3 => Uint32,     // shape @ offset 24
                        4 => Float32,    // y_offset @ offset 28（世界路径行顶部）
                        5 => Float32,    // y_height @ offset 32（世界路径行高）
                    ],
                })],
                compilation_options: compilation_options(),
            },
            fragment: Some(FragmentState {
                module: render_shader,
                entry_point: Some("fs_main_curve"),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: compilation_options(),
            }),
            primitive: PrimitiveState {
                topology: PrimitiveTopology::TriangleList,
                ..PrimitiveState::default()
            },
            depth_stencil: depth_always(),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Curve overlay pipeline：与 curve_pipeline 同顶点布局/entry，输出
        // 预乘 alpha（fs_main_curve_premul），并用 **Max 混合**。目标纹理在折叠
        // 音轨行处为透明，Max 取并集 → 多条 lane 重叠时 alpha 恒为层 alpha，
        // 重叠不加深；非重叠的 AA 边缘像素 Max 与 over 完全等价，不会产生白边。
        // （over 会让同色线重叠处略微加深，不是想要的"整层恒定不透明度"。）
        let curve_overlay_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("curve_overlay_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: render_shader,
                entry_point: Some("vs_main_curve"),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: std::mem::size_of::<CurveInstance>() as u64,
                    step_mode: VertexStepMode::Instance,
                    attributes: &vertex_attr_array![
                        0 => Float32x4,
                        1 => Float32,
                        2 => Uint32,
                        3 => Uint32,
                        4 => Float32,
                        5 => Float32,
                    ],
                })],
                compilation_options: compilation_options(),
            },
            fragment: Some(FragmentState {
                module: render_shader,
                entry_point: Some("fs_main_curve_premul"),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: Some(BlendState {
                        color: BlendComponent {
                            src_factor: BlendFactor::One,
                            dst_factor: BlendFactor::One,
                            operation: BlendOperation::Max,
                        },
                        alpha: BlendComponent {
                            src_factor: BlendFactor::One,
                            dst_factor: BlendFactor::One,
                            operation: BlendOperation::Max,
                        },
                    }),
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: compilation_options(),
            }),
            primitive: PrimitiveState {
                topology: PrimitiveTopology::TriangleList,
                ..PrimitiveState::default()
            },
            depth_stencil: depth_always(),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Velocity bar pipeline: 16-byte VelocityBarInstance vertex layout.
        // 仅描边、不填充、不加深（`fs_main_velocity`），与音符的填充+描边区分。
        let velocity_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("velocity_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: render_shader,
                entry_point: Some("vs_main_velocity"),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: std::mem::size_of::<VelocityBarInstance>() as u64,
                    step_mode: VertexStepMode::Instance,
                    attributes: &vertex_attr_array![
                        0 => Uint32x4,
                    ],
                })],
                compilation_options: compilation_options(),
            },
            fragment: Some(FragmentState {
                module: render_shader,
                entry_point: Some("fs_main_velocity"),
                targets: &[Some(ColorTargetState {
                    format,
                    // shader 输出未预乘 rgb + 覆盖 alpha（圆边 AA、gate 线 55%）；
                    // 必须开启标准 alpha 混合，否则低覆盖率边缘以完整 rgb 覆盖底色发白。
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: compilation_options(),
            }),
            primitive: PrimitiveState {
                topology: PrimitiveTopology::TriangleList,
                ..PrimitiveState::default()
            },
            depth_stencil: depth_always(),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        Self {
            pipeline,
            note_pipeline,
            note_direct_pipeline,
            immediate_note_pipeline,
            immediate_velocity_pipeline,
            velocity_pipeline,
            curve_pipeline,
            curve_overlay_pipeline,
            clear_pipeline,
            timestamp_pipeline,
            uniform_buffer,
            immediate_uniform_buffer,
            track_colors_buffer,
            track_colors_capacity: 1,
            track_offsets_buffer,
            track_offsets_capacity: 4,
            row_heights_buffer,
            row_heights_capacity: 4,
            selection_buffer,
            exclude_buffer,
            exclude_capacity,
            label_atlas,
            label_atlas_view,
            label_sampler,
            label_metrics_buffer,
            bind_group,
            immediate_bind_group,
            bind_group_layout,
            index_buffer,
        }
    }

    /// 重建共享 bind group（排除表 buffer 扩容后调用；layout 与其余 buffer 不变）。
    pub fn rebuild_bind_group(&mut self, device: &Device) {
        self.bind_group = create_render_bind_group(
            device,
            &self.bind_group_layout,
            &self.uniform_buffer,
            &self.track_colors_buffer,
            &self.selection_buffer,
            &self.track_offsets_buffer,
            &self.exclude_buffer,
            &self.row_heights_buffer,
            &self.label_atlas_view,
            &self.label_sampler,
            &self.label_metrics_buffer,
        );
        self.immediate_bind_group = create_render_bind_group(
            device,
            &self.bind_group_layout,
            &self.immediate_uniform_buffer,
            &self.track_colors_buffer,
            &self.selection_buffer,
            &self.track_offsets_buffer,
            &self.exclude_buffer,
            &self.row_heights_buffer,
            &self.label_atlas_view,
            &self.label_sampler,
            &self.label_metrics_buffer,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn create_render_bind_group(
    device: &Device,
    layout: &BindGroupLayout,
    uniform_buffer: &TrackedBuffer,
    track_colors_buffer: &TrackedBuffer,
    selection_buffer: &TrackedBuffer,
    track_offsets_buffer: &TrackedBuffer,
    exclude_buffer: &TrackedBuffer,
    row_heights_buffer: &TrackedBuffer,
    label_atlas_view: &TextureView,
    label_sampler: &Sampler,
    label_metrics_buffer: &TrackedBuffer,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("render_bind_group"),
        layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: track_colors_buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 2,
                resource: selection_buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 3,
                resource: track_offsets_buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 4,
                resource: exclude_buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 5,
                resource: row_heights_buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 6,
                resource: BindingResource::TextureView(label_atlas_view),
            },
            BindGroupEntry {
                binding: 7,
                resource: BindingResource::Sampler(label_sampler),
            },
            BindGroupEntry {
                binding: 8,
                resource: label_metrics_buffer.as_entire_binding(),
            },
        ],
    })
}
