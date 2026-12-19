//! 原始层、摘要层与局部工作区共用的 GPU 绑定资源：布局、掩码、dispatch args、
//! 显存预算与 uniform。各按键资源模块通过这些共享资源创建/重建自己的 bind group。

use std::collections::HashSet;

use wgpu::*;
use yinhe_types::KEY_COUNT;

use crate::resource::{GpuBudget, TrackedBuffer};

use super::workspace::{KeyWorkspace, WorkspacePool};

/// 资源模块执行上传/重建 bind group 时借用的共享 GPU 上下文。
pub(crate) struct CullShared<'a> {
    pub(crate) device: &'a Device,
    pub(crate) uniform_buffer: &'a Buffer,
    pub(crate) cull_layout: &'a BindGroupLayout,
    pub(crate) all_layout: &'a BindGroupLayout,
    pub(crate) track_mask: &'a TrackedBuffer,
    pub(crate) track_selected: &'a TrackedBuffer,
    pub(crate) dispatch_args: &'a TrackedBuffer,
    pub(crate) budget: &'a GpuBudget,
    pub(crate) local_workspace: bool,
    pub(crate) use_indirect: bool,
}

impl CullShared<'_> {
    pub(crate) fn create_all_bind_group(&self, all_buf: &TrackedBuffer) -> BindGroup {
        self.device.create_bind_group(&BindGroupDescriptor {
            label: Some("all_instances_bind_group"),
            layout: self.all_layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: all_buf.as_entire_binding(),
            }],
        })
    }

    pub(crate) fn create_full_cull_bind_group(
        &self,
        key: u8,
        all_buf: &TrackedBuffer,
        vis_buf: &TrackedBuffer,
        args_buf: &TrackedBuffer,
    ) -> BindGroup {
        self.device.create_bind_group(&BindGroupDescriptor {
            label: Some("cull_bind_group"),
            layout: self.cull_layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: self.uniform_buffer.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: all_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: vis_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: args_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: self.dispatch_args,
                        offset: u64::from(key) * 256,
                        size: std::num::NonZeroU64::new(256),
                    }),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: self.track_mask.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: self.track_selected.as_entire_binding(),
                },
            ],
        })
    }

    pub(crate) fn create_workspace_bind_group(
        &self,
        key: u8,
        all_buf: &TrackedBuffer,
        workspace: &WorkspacePool,
        layout: KeyWorkspace,
    ) -> BindGroup {
        let (vis_buf, vis_offset, vis_size) = workspace
            .visible_binding(layout)
            .expect("workspace visible slice materialized");
        let (args_buf, args_offset, args_size) = workspace
            .args_binding(layout)
            .expect("workspace args slice materialized");
        self.device.create_bind_group(&BindGroupDescriptor {
            label: Some("cull_local_workspace_bind_group"),
            layout: self.cull_layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: self.uniform_buffer.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: all_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: vis_buf.inner(),
                        offset: vis_offset,
                        size: std::num::NonZeroU64::new(vis_size),
                    }),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: args_buf.inner(),
                        offset: args_offset,
                        size: std::num::NonZeroU64::new(args_size),
                    }),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: self.dispatch_args.inner(),
                        offset: u64::from(key) * 256,
                        size: std::num::NonZeroU64::new(256),
                    }),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: self.track_mask.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: self.track_selected.as_entire_binding(),
                },
            ],
        })
    }
}

/// CullState 持有的共享 GPU 资源与模式配置。
pub(crate) struct SharedGpu {
    device: Device,
    bind_group_layout: BindGroupLayout,
    all_bind_group_layout: BindGroupLayout,
    dispatch_args_buffer: TrackedBuffer,
    track_mask_buffer: TrackedBuffer,
    track_selected_buffer: TrackedBuffer,
    budget: GpuBudget,
    uniform_buffer: Option<Buffer>,
    use_indirect: bool,
    local_workspace: bool,
    selected_tracks: HashSet<u16>,
}

impl SharedGpu {
    pub(crate) fn new(device: &Device, caps: crate::GpuCaps, local_workspace: bool) -> Self {
        // Android Adreno 间接绘制失效，强制回读；桌面/Metal 走间接零回读
        // （需 INDIRECT_FIRST_INSTANCE + downlevel 的 INDIRECT_EXECUTION，
        //  iOS 模拟器等软件 GPU 没有后者）。
        let use_indirect = !cfg!(target_os = "android")
            && caps.indirect_execution
            && device
                .features()
                .contains(wgpu::Features::INDIRECT_FIRST_INSTANCE);
        let bind_group_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("cull_bind_group_layout"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 4,
                    visibility: ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 5,
                    visibility: ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 6,
                    visibility: ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        // 顶点阶段专用：单 binding 的 all_instances 只读 layout。
        // 与 cull bind group 分离，render pass 引用时不会把 exclusive 的
        // STORAGE_READ_WRITE（visible_indices）带进同一 usage scope。
        let all_bind_group_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("all_instances_bind_group_layout"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        // Dispatch args + per-key note count + c_lo, KEY_COUNT slots × 256 bytes each.
        // Slot layout: [wg_x, wg_y, wg_z, count, c_lo] (20 bytes) + padding.
        // The 256-byte stride satisfies min_storage_buffer_offset_alignment
        // (typically 256). wg_x/wg_y/c_lo are host-written every frame by
        // dispatch; `count` bounds the cull scan in cull.wgsl (index < count).
        let dispatch_args_size = (KEY_COUNT * 256) as u64;
        let dispatch_args_buffer = TrackedBuffer::new(
            device,
            &BufferDescriptor {
                label: Some("cull_dispatch_args"),
                size: dispatch_args_size,
                usage: if use_indirect {
                    BufferUsages::STORAGE | BufferUsages::INDIRECT | BufferUsages::COPY_DST
                } else {
                    BufferUsages::STORAGE | BufferUsages::COPY_DST
                },
                mapped_at_creation: false,
            },
        );

        // Track visibility bitmask: fixed size = MAX_TRACKS bits (8 KB), so
        // per-key bind groups bind a stable buffer and never need recreating
        // when the track count grows. Initialized to all-visible.
        let track_mask_size = crate::vertex::MAX_TRACKS as u64 / 8;
        let track_mask_buffer = TrackedBuffer::new(
            device,
            &BufferDescriptor {
                label: Some("cull_track_mask"),
                size: track_mask_size,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: true,
            },
        );
        {
            let words = vec![u32::MAX; crate::vertex::MAX_TRACKS / 32];
            let Ok(mut mapped) = track_mask_buffer.slice(..).get_mapped_range_mut() else {
                // mapped_at_creation buffer 映射失败 = 设备不可用，无法继续渲染
                panic!("track_mask buffer not mappable at creation");
            };
            mapped.copy_from_slice(bytemuck::cast_slice(&words));
        }
        track_mask_buffer.unmap();

        // Track selection bitmask: fixed size = MAX_TRACKS bits (8 KB),
        // initialized to all-zero (= no track selected).
        let track_selected_buffer = TrackedBuffer::new(
            device,
            &BufferDescriptor {
                label: Some("cull_track_selected"),
                size: track_mask_size,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: true,
            },
        );
        {
            let words = vec![0u32; crate::vertex::MAX_TRACKS / 32];
            let Ok(mut mapped) = track_selected_buffer.slice(..).get_mapped_range_mut() else {
                panic!("track_selected buffer not mappable at creation");
            };
            mapped.copy_from_slice(bytemuck::cast_slice(&words));
        }
        track_selected_buffer.unmap();

        Self {
            device: device.clone(),
            bind_group_layout,
            all_bind_group_layout,
            dispatch_args_buffer,
            track_mask_buffer,
            track_selected_buffer,
            budget: GpuBudget::new(device),
            uniform_buffer: None,
            use_indirect,
            local_workspace,
            selected_tracks: HashSet::new(),
        }
    }

    pub(crate) fn bindings<'a>(&'a self, uniform_buffer: &'a Buffer) -> CullShared<'a> {
        CullShared {
            device: &self.device,
            uniform_buffer,
            cull_layout: &self.bind_group_layout,
            all_layout: &self.all_bind_group_layout,
            track_mask: &self.track_mask_buffer,
            track_selected: &self.track_selected_buffer,
            dispatch_args: &self.dispatch_args_buffer,
            budget: &self.budget,
            local_workspace: self.local_workspace,
            use_indirect: self.use_indirect,
        }
    }

    pub(crate) fn cull_layout(&self) -> &BindGroupLayout {
        &self.bind_group_layout
    }

    pub(crate) fn all_layout(&self) -> &BindGroupLayout {
        &self.all_bind_group_layout
    }

    pub(crate) fn dispatch_args(&self) -> &TrackedBuffer {
        &self.dispatch_args_buffer
    }

    pub(crate) fn budget(&self) -> &GpuBudget {
        &self.budget
    }

    pub(crate) fn uniform_buffer(&self) -> Option<&Buffer> {
        self.uniform_buffer.as_ref()
    }

    pub(crate) fn set_uniform_buffer(&mut self, uniform_buffer: &Buffer) {
        self.uniform_buffer = Some(uniform_buffer.clone());
    }

    pub(crate) fn use_indirect(&self) -> bool {
        self.use_indirect
    }

    pub(crate) fn local_workspace(&self) -> bool {
        self.local_workspace
    }

    pub(crate) fn selected_tracks(&self) -> &HashSet<u16> {
        &self.selected_tracks
    }

    pub(crate) fn upload_track_mask(&self, queue: &Queue, track_visible: &[bool]) {
        // 一次性打包：默认全 1，逐位清隐藏轨道。8KB 固定 buffer（MAX_TRACKS/8）。
        let mut words = vec![u32::MAX; crate::vertex::MAX_TRACKS / 32];
        for (i, &v) in track_visible
            .iter()
            .take(crate::vertex::MAX_TRACKS)
            .enumerate()
        {
            if !v {
                words[i / 32] &= !(1u32 << (i % 32));
            }
        }
        queue.write_buffer(&self.track_mask_buffer, 0, bytemuck::cast_slice(&words));
    }

    pub(crate) fn upload_track_selected(
        &mut self,
        queue: &Queue,
        track_selected: &HashSet<u16>,
    ) -> bool {
        // 轨道编号求和无法区分空集与 {0}，也不能区分 {1,2} 与 {3}。
        if &self.selected_tracks == track_selected {
            return false;
        }
        self.selected_tracks.clone_from(track_selected);
        let mut words = vec![0u32; crate::vertex::MAX_TRACKS / 32];
        for &t in track_selected {
            let t = t as usize;
            if t < crate::vertex::MAX_TRACKS {
                words[t / 32] |= 1u32 << (t % 32);
            }
        }
        queue.write_buffer(&self.track_selected_buffer, 0, bytemuck::cast_slice(&words));
        true
    }
}
