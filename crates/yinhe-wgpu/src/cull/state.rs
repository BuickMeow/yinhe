//! GPU compute cull 状态机：per-key 音符 buffer + 间接 dispatch。
//! 拆分自原 cull.rs：本文件为 CullState 实现，tick 桶索引见 `bucket.rs`。

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use wgpu::*;

use yinhe_types::{KEY_COUNT, MAX_KEY};

use crate::resource::{GpuBudget, GpuBudgetError, TrackedBuffer};

mod edit;
use crate::vertex::{NoteInstance, Uniforms};
pub use edit::{GpuEditStats, IncrementalKeyEdit};

use super::KeyBucketIndex;
use super::summary::{CullShared, SummaryLevel};

pub(crate) fn culling_relevant_eq(a: &Uniforms, b: &Uniforms) -> bool {
    a.width == b.width
        && a.height == b.height
        && a.scroll_x == b.scroll_x
        && a.keyboard_width == b.keyboard_width
        && a.pixels_per_tick == b.pixels_per_tick
        && a.key_height == b.key_height
        && a.scroll_y == b.scroll_y
        && a.mode == b.mode
        && a.lane_height == b.lane_height
        && a.orientation == b.orientation
        && a.key_count == b.key_count
        && a.key_offset == b.key_offset
        && a.row_count == b.row_count
        && a.layout_hash == b.layout_hash
}
/// Viewport tick range the cull shader may consider visible, computed with
/// the same f32 math as `cull.wgsl` plus a margin of one pixel + 2 ticks, so
/// f32 rounding near the viewport edges never drops a bucket that the exact
/// shader test could still pass.
///
/// 横向（默认）：左边界 = keyboard_width 像素（cull.wgsl 的
/// `pixel_right >= keyboard_width`），即键盘列/轨道面板列之下的音符不参与
/// 渲染，chunk 调度范围随之左移。
/// 纵向：时间轴沿 Y，可见 tick 范围由 scroll_y / height 决定。
pub(crate) fn visible_tick_range(uniforms: &Uniforms) -> (u32, u32) {
    let ppu = uniforms.pixels_per_tick;
    let pad = (1.0 / ppu).ceil() as i64 + 2;
    if uniforms.orientation == 1 {
        let ts = (((uniforms.scroll_y) / ppu).floor() as i64 - pad)
            .max(0)
            .min(u32::MAX as i64);
        let te = (((uniforms.scroll_y + uniforms.height) / ppu).ceil() as i64 + pad)
            .max(0)
            .min(u32::MAX as i64);
        return (ts as u32, te as u32);
    }
    let x_offset = uniforms.keyboard_width - uniforms.scroll_x;
    let ts = (((uniforms.keyboard_width - x_offset) / ppu).floor() as i64 - pad)
        .max(0)
        .min(u32::MAX as i64);
    let te = (((uniforms.width - x_offset) / ppu).ceil() as i64 + pad)
        .max(0)
        .min(u32::MAX as i64);
    (ts as u32, te as u32)
}

/// D 架构（局部候选工作区）在途槽位数：与典型桌面双缓冲/三缓冲匹配。
/// 所有槽位都在途时才会 device.poll 等待回收，不悄悄覆盖 GPU 仍读取的工作区。
const WORKSPACE_RING: usize = 3;
const WORKSPACE_ALIGN: u64 = 256;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct KeyWorkspace {
    pub(crate) visible_offset: u64,
    pub(crate) args_offset: u64,
    pub(crate) chunks: u32,
    pub(crate) slot: usize,
}

struct CullWorkspaceSlot {
    visible: TrackedBuffer,
    args: TrackedBuffer,
    /// 已提交但 GPU 尚未完成的帧/绘制次数（on_submitted_work_done 回调递减）。
    pending: Arc<AtomicU32>,
}

fn align_up(value: u64, align: u64) -> u64 {
    (value + align - 1) & !(align - 1)
}

pub(crate) struct CullState {
    pipeline: Option<ComputePipeline>,
    prepass_pipeline: Option<ComputePipeline>,
    compact_pipeline: Option<ComputePipeline>,
    /// 供 note_pipeline 复用为 render pipeline 的 group 1（顶点阶段索引间接读）。
    pub(crate) bind_group_layout: BindGroupLayout,
    /// 顶点阶段专用的「all_instances 只读」bind group layout（单 binding）。
    /// 与 cull bind group 分离：render pass 引用它不会把 visible_indices
    /// （STORAGE_READ_WRITE，exclusive usage）带进 render scope 与 vertex
    /// buffer 冲突。
    pub(crate) all_bind_group_layout: BindGroupLayout,
    /// Per-key bind groups (KEY_COUNT slots). `None` until the key is first uploaded.
    pub(crate) per_key_bind_groups: Vec<Option<BindGroup>>,
    /// Per-key vertex-stage bind groups（只含 all_instances）。
    per_key_all_bind_groups: Vec<Option<BindGroup>>,
    /// Per-key all-notes storage buffers (cull input), grown on demand.
    pub(crate) per_key_buffers: Vec<Option<TrackedBuffer>>,
    /// Per-key visible-index buffers (cull output: 4B u32 indices into the
    /// key's `all_instances`; draw vertex source). 256-aligned so every
    /// chunk's sparse slots [chunk*256, chunk*256+256) fit; visible slots
    /// beyond the written count hold stale data and are not drawn (draw args
    /// bound instance_count to the culled count).
    /// 索引化（12B → 4B/槽）使全曲稀疏槽位显存降到 1/3；顶点阶段经
    /// shader.wgsl 的 @group(1) 从 all_instances 间接读回完整数据。
    pub(crate) per_key_visible_buffers: Vec<Option<TrackedBuffer>>,
    /// Per-key draw args buffer（每 chunk 一个 DrawIndexedIndirectArgs，20B）。
    /// 由 cull shader 每 chunk 的线程 0 写入（chunk 顺序 = 输入顺序）；
    /// 每帧读回 CPU 缓存（`per_key_draw_args_cpu`）供直接 draw。
    ///
    /// **注意**：Adreno 730 驱动的 draw_indexed_indirect 整体失效
    /// （CPU 手写 args 依然 0 像素，真机实测），因此
    /// 不走 indirect draw，args 读回 CPU 后循环直接 `draw_indexed`。
    pub(crate) per_key_draw_args_buffers: Vec<Option<TrackedBuffer>>,
    /// Per-key 本帧 chunk args 的 CPU 缓存：每 chunk
    /// `(instance_count, first_instance)`，由 `readback_args_to_cpu` 填充，
    /// `draw_visible_notes` 直接 draw 用。skip 帧保持上次值（args 未变）。
    per_key_draw_args_cpu: Vec<Vec<(u32, u32)>>,
    /// Per-track visibility bitmask (1 bit per track, MAX_TRACKS bits).
    /// Written by `upload_track_mask`; read by cull.wgsl (binding 5).
    /// Fixed-size (MAX_TRACKS/8 bytes) so per-key bind groups never need
    /// recreating on track-count growth.
    track_mask_buffer: TrackedBuffer,
    /// Per-track selection bitmask (1 bit per track, MAX_TRACKS bits).
    /// Written by `upload_track_selected`; read by cull.wgsl (binding 6).
    /// Selected tracks' visible instances are partitioned to the back so the
    /// host draws them last (global selected-on-top). Fixed-size like
    /// `track_mask_buffer` so per-key bind groups never need recreating.
    track_selected_buffer: TrackedBuffer,
    /// Chunk count dispatched for each key in the current frame (0 = none).
    /// Filled by `dispatch_cull`, read by `draw_visible_notes`.
    pub(crate) frame_chunk_counts: [u32; KEY_COUNT],

    /// Per-key note count at last upload (in NoteInstance units).
    per_key_counts: [u32; KEY_COUNT],

    /// Per-key tick-bucket index (CPU side), built at upload time. Used each
    /// frame to dispatch only the chunks whose tick range can intersect the
    /// viewport — GPU traffic per frame drops from O(all notes) to O(visible).
    pub(crate) bucket_indexes: Vec<Option<KeyBucketIndex>>,

    /// Per-key dispatch args buffer: KEY_COUNT slots × 256 bytes each.
    /// Slot k is at byte offset k * 256 (satisfies
    /// `min_storage_buffer_offset_alignment`, typically 256):
    ///   - [0..12)  `DispatchIndirectArgs` (wg_x, wg_y, wg_z=1), host-written
    ///     every frame (wg_x = chunk_count, wg_y = ceil(chunk_count/65535)).
    ///   - [12..16) note count at last upload (u32), read by `cull.wgsl` as the
    ///     cull bound instead of `arrayLength` — the buffer capacity can exceed
    ///     the written count (grown buffers, shrunk keys), and the tail holds
    ///     stale/uninitialized data that would be culled as ghost notes.
    ///   - [16..20) c_lo (first dispatched chunk of the frame, host-written
    ///     every frame).
    dispatch_args_buffer: TrackedBuffer,
    /// 显存预算守卫：per-key buffer 增长前检查，超限返回错误而非 wgpu panic。
    budget: GpuBudget,

    /// Per-key revision at last upload (full or incremental).
    /// Compared with model.note_revisions to detect incremental re-upload needs.
    pub(crate) uploaded_key_revisions: [u64; KEY_COUNT],

    /// Uniforms snapshot from the last cull dispatch. When the culling-relevant
    /// fields match and `notes_dirty` is false, the previous frame's
    /// `visible_notes` + `indirect_args` are still valid and the dispatch can
    /// be skipped entirely.
    last_cull_uniforms: Option<Uniforms>,

    /// 上一次 dispatch 用的是哪一层：`None` = 原始音符层，
    /// `Some(i)` = 摘要档位 i。切层必须重新 dispatch（输出 buffer 不同）。
    last_cull_level: Option<usize>,

    /// 基准/诊断：最近一次实际 dispatch 的候选 chunk 数。
    /// chunk 容量 256 槽，用于估算按候选分配的局部可见索引/参数工作区。
    last_dispatched_chunks: u32,

    /// 当前设备（D 工作区耗尽全部在途槽位时 poll 回收；clear 后保留）。
    device: Device,
    /// 渲染 uniform buffer（D 局部工作区 cull bind group 每帧重建时需要；
    /// 由 InstanceRenderer 构造后注入，值为底层 wgpu Buffer 句柄 clone）。
    uniform_buffer: Option<Buffer>,
    /// D 架构：全曲原始/摘要常驻，仅可见索引与 args 使用局部候选工作区。
    local_workspace: bool,
    /// D 架构实验：在显隐/优先级判定后于 GPU 跳过完全同几何重音
    /// （按帧重新计算，不删工程/全曲候选）。
    compact_duplicates: bool,
    workspace_slots: Vec<Option<CullWorkspaceSlot>>,
    frame_key_workspace: [Option<KeyWorkspace>; KEY_COUNT],
    last_workspace_slot: Option<usize>,
    workspace_allocations: u32,
    workspace_peak_bytes: u64,

    /// 当前配置的摘要档位块宽（从粗到细）；默认取 `SUMMARY_BLOCK_TICKS`，
    /// 实验/基准可用 `new_with_caps_and_summary_blocks` 注入不同集合。
    pub(crate) summary_blocks: Vec<u32>,
    /// LOD 摘要档位（与 `summary_blocks` 对齐）。
    /// 每档持有自己的 per-key buffers/bind groups；数据量远小于原始层。
    pub(crate) summary_levels: Vec<SummaryLevel>,

    /// True when note data has been uploaded (full or incremental) since the
    /// last cull dispatch. Set by `upload_all_notes` / `upload_one_key`;
    /// cleared by `dispatch_cull`.
    notes_dirty: bool,

    /// 桌面走 GPU 间接绘制（零回读），Android Adreno 驱动间接失效走回读
    use_indirect: bool,

    /// 上次写入 selected mask 的集合：集合未变则跳过 8KB 写入，
    /// 避免每帧把 `notes_dirty` 置真而让 cull skip 优化失效。
    selected_tracks: std::collections::HashSet<u16>,
}

impl CullState {
    /// 默认按「支持间接绘制」创建（测试与桌面路径用）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn new(device: &Device) -> Self {
        Self::new_with_caps(device, crate::GpuCaps::default())
    }

    pub(crate) fn new_with_caps(device: &Device, caps: crate::GpuCaps) -> Self {
        Self::new_with_caps_and_summary_blocks(device, caps, &crate::pianoroll::SUMMARY_BLOCK_TICKS)
    }

    pub(crate) fn new_with_caps_and_summary_blocks(
        device: &Device,
        caps: crate::GpuCaps,
        summary_blocks: &[u32],
    ) -> Self {
        Self::new_with_caps_summary_blocks_workspace(device, caps, summary_blocks, false)
    }

    pub(crate) fn new_with_caps_summary_blocks_workspace(
        device: &Device,
        caps: crate::GpuCaps,
        summary_blocks: &[u32],
        local_workspace: bool,
    ) -> Self {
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

        // 计算管线不在此创建：推迟到首次全量上传（`ensure_pipeline`）。
        // 原因：部分环境（如 Android 模拟器的 MoltenVK）编译使用 workgroup
        // 共享内存的 compute shader 会失败并导致 device lost；CPU 渲染路径
        // 从不使用 cull，推迟创建后这些环境可以正常渲染。

        // Dispatch args + per-key note count + c_lo, KEY_COUNT slots × 256 bytes each.
        // Slot layout: [wg_x, wg_y, wg_z, count, c_lo] (20 bytes) + padding.
        // The 256-byte stride satisfies min_storage_buffer_offset_alignment
        // (typically 256). wg_x/wg_y/c_lo are host-written every frame by
        // `dispatch_cull`; `count` bounds the cull scan in cull.wgsl (index < count).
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

        let summary_blocks: Vec<u32> = summary_blocks.to_vec();
        let summary_levels = summary_blocks
            .iter()
            .map(|&block| SummaryLevel::new_with_caps_mode(caps, local_workspace, block))
            .collect();
        Self {
            pipeline: None,
            prepass_pipeline: None,
            compact_pipeline: None,
            bind_group_layout,
            all_bind_group_layout,
            per_key_bind_groups: (0..KEY_COUNT).map(|_| None).collect(),
            per_key_all_bind_groups: (0..KEY_COUNT).map(|_| None).collect(),
            per_key_buffers: (0..KEY_COUNT).map(|_| None).collect(),
            per_key_visible_buffers: (0..KEY_COUNT).map(|_| None).collect(),
            per_key_draw_args_buffers: (0..KEY_COUNT).map(|_| None).collect(),
            per_key_draw_args_cpu: (0..KEY_COUNT).map(|_| Vec::new()).collect(),
            track_mask_buffer,
            track_selected_buffer,
            frame_chunk_counts: [0; KEY_COUNT],
            per_key_counts: [0; KEY_COUNT],
            bucket_indexes: (0..KEY_COUNT).map(|_| None).collect(),
            dispatch_args_buffer,
            budget: GpuBudget::new(device),
            uploaded_key_revisions: [0; KEY_COUNT],
            last_cull_uniforms: None,
            last_cull_level: None,
            last_dispatched_chunks: 0,
            device: device.clone(),
            uniform_buffer: None,
            local_workspace,
            compact_duplicates: local_workspace,
            workspace_slots: (0..WORKSPACE_RING).map(|_| None).collect(),
            frame_key_workspace: [None; KEY_COUNT],
            last_workspace_slot: None,
            workspace_allocations: 0,
            workspace_peak_bytes: 0,
            summary_blocks,
            summary_levels,
            notes_dirty: false,
            use_indirect,
            selected_tracks: Default::default(),
        }
    }

    /// Update the per-track visibility bitmask. Called whenever track_visible
    /// changes (before/while the background full rebuild runs), so the cull
    /// shader immediately stops emitting hidden tracks' notes from the current
    /// (possibly stale) buffers.
    ///
    /// Marks `notes_dirty` so the next `dispatch_cull` re-runs even when the
    /// culling-relevant uniforms are unchanged (mask change must invalidate
    /// the skip optimization).
    pub(crate) fn upload_track_mask(&mut self, queue: &Queue, track_visible: &[bool]) {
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
        self.notes_dirty = true;
    }

    /// Update the per-track selection bitmask (selected tracks drawn on top).
    /// Cheap no-op when the selection set is unchanged,
    /// so callers may invoke it every frame without defeating the cull skip
    /// optimization. Marks `notes_dirty` on change so the next `dispatch_cull`
    /// re-partitions the visible output.
    pub(crate) fn upload_track_selected(
        &mut self,
        queue: &Queue,
        track_selected: &std::collections::HashSet<u16>,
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
        self.notes_dirty = true;
        true
    }

    /// Upload notes for all KEY_COUNT keys. `notes` is a flat buffer; `per_key_offsets`
    /// slices it into per-key segments. Each key gets its own storage buffer
    /// (grown on demand) and bind group, keeping every binding under the
    /// `max_storage_buffer_binding_size` limit regardless of total note count.
    /// 惰性创建 cull 计算管线（首次全量上传时调用）。
    ///
    /// 推迟创建的原因：部分环境（Android 模拟器的 MoltenVK）编译使用
    /// workgroup 共享内存的 compute shader 会失败并导致 device lost；
    /// CPU 渲染路径从不使用 cull，推迟创建后这些环境可以正常渲染。
    fn ensure_pipeline(&mut self, device: &Device) {
        if self.pipeline.is_some() {
            return;
        }
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("cull_shader"),
            source: ShaderSource::Wgsl(include_str!("../cull.wgsl").into()),
        });
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("cull_pipeline_layout"),
            bind_group_layouts: &[Some(&self.bind_group_layout)],
            immediate_size: 0,
        });
        let make_pipeline = |entry: &str, label: &str| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                module: &shader,
                entry_point: Some(entry),
                compilation_options: PipelineCompilationOptions::default(),
                cache: None,
            })
        };
        self.pipeline = Some(make_pipeline("main", "cull_pipeline"));
        if self.compact_active() {
            self.prepass_pipeline = Some(make_pipeline("prepass", "cull_prepass_pipeline"));
            self.compact_pipeline = Some(make_pipeline("main_compact", "cull_compact_pipeline"));
        }
        tracing::info!("GPU cull 计算管线已创建（首次全量上传，惰性）");
    }

    pub(crate) fn upload_all_notes(
        &mut self,
        device: &Device,
        queue: &Queue,
        uniform_buffer: &Buffer,
        notes: &[NoteInstance],
        per_key_offsets: &[u32; KEY_COUNT + 1],
        key_revisions: &[u64; KEY_COUNT],
    ) -> Result<(), GpuBudgetError> {
        self.ensure_pipeline(device);
        for key in 0u8..=MAX_KEY {
            let start = per_key_offsets[key as usize] as usize;
            let end = per_key_offsets[key as usize + 1] as usize;
            let key_notes = &notes[start..end];
            self.upload_one_key(device, queue, uniform_buffer, key, key_notes)?;
            self.uploaded_key_revisions[key as usize] = key_revisions[key as usize];
        }
        self.notes_dirty = true;
        Ok(())
    }

    /// Grow (if needed) + write + bind-group-recreate (if any buffer grew) for
    /// one key. Visible buffer is 256-aligned (chunk*256 sparse slots); draw
    /// args buffer holds one DrawIndirectArgs per chunk. The three buffers
    /// grow together so the bind group always sees consistent sizes.
    pub(crate) fn upload_one_key(
        &mut self,
        device: &Device,
        queue: &Queue,
        uniform_buffer: &Buffer,
        key: u8,
        notes: &[NoteInstance],
    ) -> Result<(), GpuBudgetError> {
        self.ensure_pipeline(device);
        // 空 key 不建缓冲：省 3 次 create_buffer + bind_group，首帧 128→非空数
        if notes.is_empty() {
            for buf in [
                &mut self.per_key_buffers[key as usize],
                &mut self.per_key_visible_buffers[key as usize],
                &mut self.per_key_draw_args_buffers[key as usize],
            ] {
                buf.take();
            }
            self.per_key_bind_groups[key as usize] = None;
            self.per_key_all_bind_groups[key as usize] = None;
            self.per_key_counts[key as usize] = 0;
            self.per_key_draw_args_cpu[key as usize].clear();
            self.frame_chunk_counts[key as usize] = 0;
            self.bucket_indexes[key as usize] = None;
            self.notes_dirty = true;
            return Ok(());
        }
        let needed = notes.len() as u64 * std::mem::size_of::<NoteInstance>() as u64;
        let chunk_total = (notes.len() as u64).div_ceil(256).max(1);

        if self.local_workspace {
            let need_recreate = match &self.per_key_buffers[key as usize] {
                None => true,
                Some(buf) => buf.size() < needed,
            };
            if need_recreate {
                self.per_key_buffers[key as usize].take();
                let all_size = needed.max(4096);
                self.budget.reserve(all_size)?;
                let all_buf = TrackedBuffer::new(
                    device,
                    &BufferDescriptor {
                        label: Some("all_notes_key"),
                        size: all_size,
                        usage: BufferUsages::STORAGE
                            | BufferUsages::COPY_SRC
                            | BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    },
                );
                self.per_key_buffers[key as usize] = Some(all_buf);
                self.per_key_all_bind_groups[key as usize] = Some(
                    device.create_bind_group(&BindGroupDescriptor {
                        label: Some("all_instances_bind_group"),
                        layout: &self.all_bind_group_layout,
                        entries: &[BindGroupEntry {
                            binding: 0,
                            resource: self.per_key_buffers[key as usize]
                                .as_ref()
                                .expect("just created")
                                .as_entire_binding(),
                        }],
                    }),
                );
            }
            let index = {
                if let Some(ref buf) = self.per_key_buffers[key as usize] {
                    queue.write_buffer(buf, 0, bytemuck::cast_slice(notes));
                }
                KeyBucketIndex::build(notes)
            };
            self.per_key_counts[key as usize] = notes.len() as u32;
            self.bucket_indexes[key as usize] = Some(index);
            self.notes_dirty = true;
            return Ok(());
        }

        // Visible buffer is 256-aligned so every chunk's sparse slots
        // [chunk*256, chunk*256+256) fit; slots are 4B u32 indices now.
        let vis_size = chunk_total * 256 * std::mem::size_of::<u32>() as u64;
        // DrawIndexedIndirectArgs = 5 × u32 = 20B per chunk, two lists
        // (unselected + selected) → 40B per chunk.
        let args_size = chunk_total * std::mem::size_of::<u32>() as u64 * 10;

        let need_recreate = match &self.per_key_buffers[key as usize] {
            None => true,
            Some(buf) => buf.size() < needed,
        } || match &self.per_key_visible_buffers[key as usize] {
            None => true,
            Some(buf) => buf.size() < vis_size,
        } || match &self.per_key_draw_args_buffers[key as usize] {
            None => true,
            Some(buf) => buf.size() < args_size,
        };
        if need_recreate {
            // 释放旧的三个 buffer（如有）并创建新的三个：
            //   all_notes: 大小 needed.max(4096)，usage STORAGE | COPY_DST
            //   visible:   大小 vis_size（4B 索引），usage STORAGE | VERTEX
            //   draw_args: 大小 args_size，usage STORAGE | COPY_SRC | COPY_DST
            // 只释放当前 key 的三个 buffer——不能遍历全部 keys，那会销毁
            // 其他 key 的 buffer，全量上传后只剩最后一个 key 存活。
            // 旧 buffer 随 take 立即 drop，TrackedBuffer 自动 sub_gpu_resource。
            for buf in [
                &mut self.per_key_buffers[key as usize],
                &mut self.per_key_visible_buffers[key as usize],
                &mut self.per_key_draw_args_buffers[key as usize],
            ] {
                buf.take();
            }

            // 显存预算检查（在旧 buffer 释放后检查：used 已减掉旧 buffer 占用量）。
            // 超限时返回错误，上层记录日志并降级（不 panic、不创建超限 buffer）。
            let all_size = needed.max(4096);
            self.budget.reserve(all_size + vis_size + args_size)?;
            let all_buf = TrackedBuffer::new(
                device,
                &BufferDescriptor {
                    label: Some("all_notes_key"),
                    size: all_size,
                    usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
            );
            self.per_key_buffers[key as usize] = Some(all_buf);

            let vis_buf = TrackedBuffer::new(
                device,
                &BufferDescriptor {
                    label: Some("visible_indices_key"),
                    size: vis_size,
                    // COPY_SRC so tests can read back the culled output;
                    // COPY_DST so tests can overwrite slots directly.
                    usage: BufferUsages::STORAGE
                        | BufferUsages::VERTEX
                        | BufferUsages::COPY_SRC
                        | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
            );
            self.per_key_visible_buffers[key as usize] = Some(vis_buf);

            let args_buf = TrackedBuffer::new(
                device,
                &BufferDescriptor {
                    label: Some("draw_args_key"),
                    size: args_size,
                    // COPY_SRC 供 Adreno 回读 + 诊断；INDIRECT 供桌面直接 draw_indexed_indirect
                    usage: if self.use_indirect {
                        BufferUsages::STORAGE
                            | BufferUsages::INDIRECT
                            | BufferUsages::COPY_SRC
                            | BufferUsages::COPY_DST
                    } else {
                        BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST
                    },
                    mapped_at_creation: false,
                },
            );
            self.per_key_draw_args_buffers[key as usize] = Some(args_buf);

            self.recreate_cull_bind_group(device, uniform_buffer, key);
        }

        // GPU 写（memcpy 到 staging）与 tick 索引重建并行执行：编辑场景两者
        // 都是 O(key 音符数)，重叠后每帧只付 max(write, build) 而非两者之和。
        let index = rayon::join(
            || {
                if !notes.is_empty()
                    && let Some(ref buf) = self.per_key_buffers[key as usize]
                {
                    queue.write_buffer(buf, 0, bytemuck::cast_slice(notes));
                }
            },
            || KeyBucketIndex::build(notes),
        )
        .1;
        self.per_key_counts[key as usize] = notes.len() as u32;

        // Rebuild the tick-bucket index for this key (notes are sorted by
        // start_tick). Rebuilt on every upload, including shrunk keys.
        self.bucket_indexes[key as usize] = Some(index);

        self.notes_dirty = true;
        Ok(())
    }

    pub(crate) fn use_indirect(&self) -> bool {
        self.use_indirect
    }

    pub(crate) fn summary_blocks(&self) -> &[u32] {
        &self.summary_blocks
    }

    pub(crate) fn last_dispatched_chunks(&self) -> u32 {
        self.last_dispatched_chunks
    }

    /// The per-key vertex-stage bind group (only `all_instances`).
    /// Render pass 用它做索引间接读，不会把 exclusive 的 visible_indices
    /// usage 带进 render scope。
    pub(crate) fn per_key_all_bind_group(&self, key: u8) -> Option<&BindGroup> {
        self.per_key_all_bind_groups[key as usize].as_ref()
    }

    /// Recreate the bind group for a single key (after its buffer grew).
    /// Binds: uniform, all_notes[k], visible_notes[k], per-key draw_args[k],
    /// and the dispatch-args slot k (256-byte slice at offset k*256).
    fn recreate_cull_bind_group(&mut self, device: &Device, uniform_buffer: &Buffer, key: u8) {
        // TrackedBuffer 有意不实现 Clone，bind group 只需借用引用。
        let all_buf = match &self.per_key_buffers[key as usize] {
            Some(b) => b,
            None => return,
        };
        let vis_buf = match &self.per_key_visible_buffers[key as usize] {
            Some(b) => b,
            None => return,
        };
        let args_buf = match &self.per_key_draw_args_buffers[key as usize] {
            Some(b) => b,
            None => return,
        };
        self.per_key_bind_groups[key as usize] =
            Some(device.create_bind_group(&BindGroupDescriptor {
                label: Some("cull_bind_group"),
                layout: &self.bind_group_layout,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: uniform_buffer.as_entire_binding(),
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
                            buffer: &self.dispatch_args_buffer,
                            offset: key as u64 * 256,
                            size: std::num::NonZeroU64::new(256),
                        }),
                    },
                    BindGroupEntry {
                        binding: 5,
                        resource: self.track_mask_buffer.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 6,
                        resource: self.track_selected_buffer.as_entire_binding(),
                    },
                ],
            }));
        // 顶点阶段专用 bind group（只含 all_instances）：grow 后必须重建。
        self.per_key_all_bind_groups[key as usize] =
            Some(device.create_bind_group(&BindGroupDescriptor {
                label: Some("all_instances_bind_group"),
                layout: &self.all_bind_group_layout,
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: all_buf.as_entire_binding(),
                }],
            }));
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.per_key_all_bind_groups.iter().any(|bg| bg.is_some())
    }

    /// Drop all per-key note buffers / bind groups and reset tracking state so
    /// the next upload is forced down the full-upload path (cull_ready → false).
    ///
    /// Called when the active document changes (close / switch / new) to avoid
    /// stale note data leaking from the previous document into the next render.
    /// The shared `dispatch_args_buffer` is reused (it'll be overwritten on the
    /// next `dispatch_cull`).
    pub(crate) fn clear_cull(&mut self) {
        for buf in self
            .per_key_buffers
            .iter_mut()
            .chain(self.per_key_visible_buffers.iter_mut())
            .chain(self.per_key_draw_args_buffers.iter_mut())
        {
            // take 即 drop，TrackedBuffer 自动 sub_gpu_resource。
            buf.take();
        }
        self.per_key_bind_groups.fill(None);
        self.per_key_all_bind_groups.fill(None);
        self.per_key_counts.fill(0);
        self.frame_chunk_counts.fill(0);
        self.bucket_indexes.fill(None);
        self.per_key_draw_args_cpu.iter_mut().for_each(Vec::clear);
        self.uploaded_key_revisions.fill(0);
        for level in &mut self.summary_levels {
            level.clear();
        }
        self.last_cull_uniforms = None;
        self.last_cull_level = None;
        self.last_dispatched_chunks = 0;
        self.notes_dirty = false;
        for slot in &mut self.workspace_slots {
            *slot = None;
        }
        self.frame_key_workspace = [None; KEY_COUNT];
        self.last_workspace_slot = None;
        self.workspace_allocations = 0;
        self.workspace_peak_bytes = 0;
    }

    /// 清空全部摘要档位，释放显存；原始层不动。
    pub(crate) fn clear_summaries(&mut self) {
        for level in &mut self.summary_levels {
            level.clear();
        }
    }

    pub(crate) fn set_uniform_buffer(&mut self, uniform_buffer: &Buffer) {
        self.uniform_buffer = Some(uniform_buffer.clone());
    }

    pub(crate) fn compact_active(&self) -> bool {
        self.local_workspace && self.compact_duplicates
    }

    pub(crate) fn set_compact_duplicates(&mut self, enabled: bool) {
        self.compact_duplicates = enabled;
    }

    pub(crate) fn local_workspace_enabled(&self) -> bool {
        self.local_workspace
    }

    pub(crate) fn local_workspace_stats(&self) -> (u32, u64, u64, u32, u64) {
        let resident: u64 = self
            .workspace_slots
            .iter()
            .flatten()
            .map(|ws| ws.visible.size() + ws.args.size())
            .sum();
        let in_flight = self
            .workspace_slots
            .iter()
            .flatten()
            .filter(|ws| ws.pending.load(Ordering::Acquire) > 0)
            .count() as u32;
        let last_bytes = self
            .last_workspace_slot
            .and_then(|i| self.workspace_slots.get(i).and_then(|s| s.as_ref()))
            .map(|ws| ws.visible.size() + ws.args.size())
            .unwrap_or(0);
        (
            self.workspace_allocations,
            resident,
            self.workspace_peak_bytes,
            in_flight,
            last_bytes,
        )
    }

    /// 获取/扩容局部工作区槽位；优先复用 GPU 已完成（pending==0）的槽位，
    /// 全部在途才 poll 等回调回收，保证 CPU 不覆盖 GPU 仍读取的工作区。
    fn acquire_workspace(
        &mut self,
        needed_visible: u64,
        needed_args: u64,
    ) -> Result<usize, GpuBudgetError> {
        loop {
            let mut chosen = None;
            let mut all_busy = true;
            for (i, slot) in self.workspace_slots.iter().enumerate() {
                match slot {
                    Some(ws) if ws.pending.load(Ordering::Acquire) > 0 => {}
                    Some(_) => {
                        chosen = Some(i);
                        break;
                    }
                    None => {
                        all_busy = false;
                        chosen = Some(i);
                        break;
                    }
                }
            }
            if chosen.is_none() && all_busy {
                // 所有槽位都有未完成提交：等待回调释放，绝不覆盖在途数据。
                let _ = self.device.poll(PollType::wait_indefinitely());
                continue;
            }
            let idx = chosen.expect("workspace slot exists");
            let need_alloc = match &self.workspace_slots[idx] {
                None => true,
                Some(ws) => ws.visible.size() < needed_visible || ws.args.size() < needed_args,
            };
            if need_alloc {
                let pending = self.workspace_slots[idx]
                    .as_ref()
                    .map(|ws| Arc::clone(&ws.pending))
                    .unwrap_or_else(|| Arc::new(AtomicU32::new(0)));
                if pending.load(Ordering::Acquire) > 0 {
                    continue;
                }
                // 先释放旧缓冲再按预算检查新分配，避免瞬时双份峰值。
                self.workspace_slots[idx] = None;
                let vis_cap = needed_visible
                    .max(64 * 256 * 4)
                    .checked_next_power_of_two()
                    .ok_or(GpuBudgetError::AllocationTooLarge {
                        requested: u64::MAX,
                        limit: self.budget.max_allocation_hint(),
                    })?;
                let args_cap = needed_args.max(1024).checked_next_power_of_two().ok_or(
                    GpuBudgetError::AllocationTooLarge {
                        requested: u64::MAX,
                        limit: self.budget.max_allocation_hint(),
                    },
                )?;
                self.budget.reserve(vis_cap + args_cap)?;
                let visible = TrackedBuffer::new(
                    &self.device,
                    &BufferDescriptor {
                        label: Some("cull_local_visible_workspace"),
                        size: vis_cap,
                        usage: BufferUsages::STORAGE
                            | BufferUsages::VERTEX
                            | BufferUsages::COPY_SRC
                            | BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    },
                );
                let args = TrackedBuffer::new(
                    &self.device,
                    &BufferDescriptor {
                        label: Some("cull_local_args_workspace"),
                        size: args_cap,
                        usage: if self.use_indirect {
                            BufferUsages::STORAGE
                                | BufferUsages::INDIRECT
                                | BufferUsages::COPY_SRC
                                | BufferUsages::COPY_DST
                        } else {
                            BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST
                        },
                        mapped_at_creation: false,
                    },
                );
                self.workspace_slots[idx] = Some(CullWorkspaceSlot {
                    visible,
                    args,
                    pending,
                });
                self.workspace_allocations += 1;
                let resident: u64 = self
                    .workspace_slots
                    .iter()
                    .flatten()
                    .map(|ws| ws.visible.size() + ws.args.size())
                    .sum();
                self.workspace_peak_bytes = self.workspace_peak_bytes.max(resident);
            }
            return Ok(idx);
        }
    }

    /// 按本帧各 key 的候选 chunk 数分配局部工作区：
    /// 每 key 的 visible 区 = C*256*4B，args 区 = align256(C*40B)（两段各 C 条），
    /// 偏移均满足 256B storage binding 对齐；最后的总容量由调用方 acquire。
    fn layout_workspace(
        &mut self,
        key_lo: u8,
        key_hi: u8,
        chunk_counts: &[u32; KEY_COUNT],
    ) -> Result<(usize, [Option<KeyWorkspace>; KEY_COUNT]), GpuBudgetError> {
        let mut layouts = [None; KEY_COUNT];
        let mut vis_cursor = 0u64;
        let mut args_cursor = 0u64;
        for key in key_lo..=key_hi {
            let chunks = chunk_counts[key as usize];
            if chunks == 0 {
                continue;
            }
            let vis_size = u64::from(chunks) * 256 * 4;
            let args_per_chunk = if self.compact_active() { 60 } else { 40 };
            let args_size = u64::from(chunks) * args_per_chunk;
            let vis_offset = vis_cursor;
            vis_cursor =
                vis_cursor
                    .checked_add(vis_size)
                    .ok_or(GpuBudgetError::AllocationTooLarge {
                        requested: u64::MAX,
                        limit: self.budget.max_allocation_hint(),
                    })?;
            args_cursor = align_up(args_cursor, WORKSPACE_ALIGN);
            let args_offset = args_cursor;
            args_cursor =
                args_cursor
                    .checked_add(args_size)
                    .ok_or(GpuBudgetError::AllocationTooLarge {
                        requested: u64::MAX,
                        limit: self.budget.max_allocation_hint(),
                    })?;
            layouts[key as usize] = Some(KeyWorkspace {
                visible_offset: vis_offset,
                args_offset,
                chunks,
                slot: 0,
            });
        }
        let slot = self.acquire_workspace(vis_cursor, align_up(args_cursor, WORKSPACE_ALIGN))?;
        for layout in layouts.iter_mut().flatten() {
            layout.slot = slot;
        }
        Ok((slot, layouts))
    }

    fn create_workspace_bind_group(
        &self,
        key: u8,
        all_buf: &TrackedBuffer,
        layout: KeyWorkspace,
        uniform_buffer: &Buffer,
    ) -> BindGroup {
        let ws = self.workspace_slots[layout.slot]
            .as_ref()
            .expect("workspace slot materialized");
        let vis_size = u64::from(layout.chunks) * 256 * 4;
        let args_per_chunk = if self.compact_active() { 60 } else { 40 };
        let args_size = u64::from(layout.chunks) * args_per_chunk;
        self.device.create_bind_group(&BindGroupDescriptor {
            label: Some("cull_local_workspace_bind_group"),
            layout: &self.bind_group_layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: uniform_buffer.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: all_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: ws.visible.inner(),
                        offset: layout.visible_offset,
                        size: std::num::NonZeroU64::new(vis_size),
                    }),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: ws.args.inner(),
                        offset: layout.args_offset,
                        size: std::num::NonZeroU64::new(args_size),
                    }),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: self.dispatch_args_buffer.inner(),
                        offset: u64::from(key) * 256,
                        size: std::num::NonZeroU64::new(256),
                    }),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: self.track_mask_buffer.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: self.track_selected_buffer.as_entire_binding(),
                },
            ],
        })
    }

    #[cfg(test)]
    pub(crate) fn test_args_cpu(&self, key: u8) -> &[(u32, u32)] {
        &self.per_key_draw_args_cpu[key as usize]
    }

    /// 每帧提交后调用一次（D 模式下）：为当前使用的工作区槽位登记一次在途引用，
    /// GPU 完成该提交后回调递减。跳帧绘制（dispatch skip）也会登记，避免写新数据
    /// 覆盖仍被旧绘制命令读取的输出。
    pub(crate) fn workspace_frame_submitted(&self, queue: &Queue) {
        if !self.local_workspace {
            return;
        }
        let Some(slot_idx) = self.last_workspace_slot else {
            return;
        };
        let Some(Some(ws)) = self.workspace_slots.get(slot_idx) else {
            return;
        };
        let pending = Arc::clone(&ws.pending);
        pending.fetch_add(1, Ordering::AcqRel);
        queue.on_submitted_work_done(move || {
            pending.fetch_sub(1, Ordering::AcqRel);
        });
    }

    /// Dispatch the cull pass per key. Each key writes into its own visible
    /// buffer's fixed sparse slots + its per-key draw-args buffer.
    ///
    /// Only keys in `key_lo..=key_hi` are dispatched — off-screen keys would
    /// produce zero visible instances anyway, so skipping them saves both CPU
    /// dispatch overhead and GPU compute work.
    ///
    /// **Tick-bucket culling**: per key, the viewport tick range (with a
    /// conservative margin) is binary-searched against the key's bucket index
    /// to find the chunk range [c_lo, c_lo + chunk_count) that can possibly be
    /// visible. Only those chunks are dispatched; wg_x/wg_y/c_lo are written
    /// into the dispatch-args slot every frame (one blob for all KEY_COUNT
    /// keys). `count` stays cached on the CPU.
    ///
    /// **Skip optimization**: if no notes were re-uploaded (`!notes_dirty`) and
    /// the culling-relevant uniform fields match the last dispatch, the previous
    /// frame's `visible_notes` + per-key draw args are still valid and the
    /// entire dispatch is skipped. This makes idle frames (no scroll, no edit)
    /// cost zero GPU compute work.
    /// 是否跳过本帧 dispatch（uniform 与 notes 都没变，上帧输出仍有效）。
    pub(crate) fn dispatch_cull(
        &mut self,
        encoder: &mut CommandEncoder,
        queue: &Queue,
        key_lo: u8,
        key_hi: u8,
        uniforms: &Uniforms,
    ) -> bool {
        // Skip if nothing changed since last cull (and the last dispatch used
        // this same raw layer — a summary layer switch must re-dispatch).
        if !self.notes_dirty
            && self.last_cull_level.is_none()
            && self
                .last_cull_uniforms
                .as_ref()
                .is_some_and(|last| culling_relevant_eq(last, uniforms))
        {
            return false;
        }

        // Viewport tick range, computed with the same f32 math as the shader
        // plus a small margin so the bucket query stays conservative.
        let (tick_start, tick_end) = visible_tick_range(uniforms);

        // Per-key dispatch info: (wg_x, wg_y, wg_z=1, count, c_lo, candidate_chunks).
        let mut info = [0u32; KEY_COUNT * 64];
        let mut chunk_counts = [0u32; KEY_COUNT];
        for key in 0..KEY_COUNT {
            let slot = key * 64;
            let (c_lo, c_hi) = if uniforms.pr_key_hidden(key as u8) {
                (0, 0)
            } else {
                self.bucket_indexes[key]
                    .as_ref()
                    .and_then(|idx| idx.visible_chunk_range(tick_start, tick_end))
                    .unwrap_or((0, 0))
            };
            let chunk_count = c_hi - c_lo;
            chunk_counts[key] = chunk_count;
            info[slot] = chunk_count.min(65535);
            info[slot + 1] = chunk_count.div_ceil(65535);
            info[slot + 2] = 1;
            info[slot + 3] = self.per_key_counts[key];
            info[slot + 4] = c_lo;
            info[slot + 5] = chunk_count;
            self.frame_chunk_counts[key] = chunk_count;
        }
        let mut dispatched_keys = 0u32;
        let mut total_chunks = 0u32;
        for key in key_lo..=key_hi {
            let chunks = chunk_counts[key as usize];
            if chunks > 0 && !uniforms.pr_key_hidden(key) {
                dispatched_keys += 1;
                total_chunks += chunks;
            }
        }
        self.last_dispatched_chunks = total_chunks;
        tracing::debug!(
            "[cull-dispatch] scroll_x={} ts={} te={} dispatched_keys={dispatched_keys} total_chunks={total_chunks}",
            uniforms.scroll_x,
            tick_start,
            tick_end,
        );
        queue.write_buffer(&self.dispatch_args_buffer, 0, bytemuck::cast_slice(&info));

        if self.pipeline.is_none() {
            return false;
        }
        if self.local_workspace {
            if total_chunks == 0 {
                // 零候选：不分配/不触碰工作区；本帧无任何绘制项。
                self.frame_key_workspace = [None; KEY_COUNT];
                self.last_workspace_slot = None;
                self.last_cull_uniforms = Some(*uniforms);
                self.last_cull_level = None;
                self.notes_dirty = false;
                return true;
            }
            match self.layout_workspace(key_lo, key_hi, &chunk_counts) {
                Ok((slot, layouts)) => {
                    self.frame_key_workspace = layouts;
                    self.last_workspace_slot = Some(slot);
                }
                Err(e) => {
                    tracing::error!("[cull] 局部工作区分配失败：{e}");
                    return false;
                }
            }
        }

        if self.local_workspace {
            let Some(uniform_buffer) = self.uniform_buffer.clone() else {
                tracing::error!("[cull] 局部工作区缺少 uniform buffer");
                return false;
            };
            let mut bgs: Vec<(u8, BindGroup)> = Vec::new();
            for key in key_lo..=key_hi {
                if uniforms.pr_key_hidden(key) || info[key as usize * 64] == 0 {
                    continue;
                }
                let Some(layout) = self.frame_key_workspace[key as usize] else {
                    continue;
                };
                let Some(all_buf) = self.per_key_buffers[key as usize].as_ref() else {
                    continue;
                };
                bgs.push((
                    key,
                    self.create_workspace_bind_group(key, all_buf, layout, &uniform_buffer),
                ));
            }
            if self.compact_active() {
                let Some(prepass) = self.prepass_pipeline.as_ref() else {
                    tracing::error!("[cull] 缺少 prepass pipeline");
                    return false;
                };
                let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                    label: Some("note_cull_prepass"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(prepass);
                for (key, bg) in &bgs {
                    pass.set_bind_group(0, bg, &[]);
                    let slot = *key as usize * 64;
                    if self.use_indirect {
                        pass.dispatch_workgroups_indirect(
                            &self.dispatch_args_buffer,
                            u64::from(*key) * 256,
                        );
                    } else {
                        pass.dispatch_workgroups(info[slot], info[slot + 1], 1);
                    }
                }
                drop(pass);
            }
            let main_pipeline = if self.compact_active() {
                self.compact_pipeline.as_ref()
            } else {
                self.pipeline.as_ref()
            };
            let Some(main_pipeline) = main_pipeline else {
                tracing::error!("[cull] 缺少 cull pipeline");
                return false;
            };
            let mut cull_pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("note_cull"),
                timestamp_writes: None,
            });
            cull_pass.set_pipeline(main_pipeline);
            for (key, bg) in &bgs {
                cull_pass.set_bind_group(0, bg, &[]);
                let slot = *key as usize * 64;
                if self.use_indirect {
                    cull_pass.dispatch_workgroups_indirect(
                        &self.dispatch_args_buffer,
                        u64::from(*key) * 256,
                    );
                } else {
                    cull_pass.dispatch_workgroups(info[slot], info[slot + 1], 1);
                }
            }
            drop(cull_pass);
        } else {
            let mut cull_pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("note_cull"),
                timestamp_writes: None,
            });
            let Some(pipeline) = &self.pipeline else {
                return false;
            };
            cull_pass.set_pipeline(pipeline);
            for key in key_lo..=key_hi {
                if uniforms.pr_key_hidden(key) {
                    continue;
                }
                let slot = key as usize * 64;
                if info[slot] == 0 {
                    continue;
                }
                let Some(bg) = &self.per_key_bind_groups[key as usize] else {
                    continue;
                };
                cull_pass.set_bind_group(0, bg, &[]);
                if self.use_indirect {
                    cull_pass
                        .dispatch_workgroups_indirect(&self.dispatch_args_buffer, key as u64 * 256);
                } else {
                    cull_pass.dispatch_workgroups(info[slot], info[slot + 1], 1);
                }
            }
            drop(cull_pass);
        }

        self.last_cull_uniforms = Some(*uniforms);
        self.last_cull_level = None;
        self.notes_dirty = false;
        true
    }

    /// 把本帧 GPU cull 写出的 args 同步读回 CPU 缓存（`per_key_draw_args_cpu`），
    /// 供 `draw_visible_notes` 直接 draw 用。
    ///
    /// **为什么读回而不是 indirect draw？** Adreno 730 驱动的
    /// `draw_indexed_indirect` 整体失效（真机实测：CPU 手写
    /// args [6,1,0,0,0]、纯 INDIRECT usage 依然 0 像素），而直接 `draw_indexed`
    /// 完全正常。跨 submit 读回则一直稳定（STORAGE→COPY_SRC barrier 正常）。
    ///
    /// 每帧派发的 chunk args 总量很小（可见 chunk × 20B，通常 < 2KB），
    /// 同步读回开销可忽略；skip 帧不调用（args 未变，缓存仍有效）。
    pub(crate) fn readback_args_to_cpu(&mut self, device: &Device, queue: &Queue) {
        // 每 key 一个 readback buffer + 一个 copy 命令，合并为一次提交。
        let mut readbacks: Vec<Option<TrackedBuffer>> = Vec::with_capacity(KEY_COUNT);
        let mut enc = device.create_command_encoder(&CommandEncoderDescriptor::default());
        for key in 0u8..=MAX_KEY {
            let source = if self.local_workspace {
                let Some(layout) = self.frame_key_workspace[key as usize] else {
                    self.per_key_draw_args_cpu[key as usize].clear();
                    readbacks.push(None);
                    continue;
                };
                let Some(Some(ws)) = self.workspace_slots.get(layout.slot) else {
                    self.per_key_draw_args_cpu[key as usize].clear();
                    readbacks.push(None);
                    continue;
                };
                Some((
                    ws.args.inner().clone(),
                    layout.args_offset,
                    layout.chunks as usize,
                ))
            } else {
                let chunk_count = self.frame_chunk_counts[key as usize] as usize;
                match &self.per_key_draw_args_buffers[key as usize] {
                    Some(src) if chunk_count > 0 => Some((src.inner().clone(), 0u64, chunk_count)),
                    _ => None,
                }
            };
            let Some((src, src_offset, chunk_count)) = source else {
                // 本帧不可见的 key：清空 CPU 缓存，防止 draw 画旧 args。
                self.per_key_draw_args_cpu[key as usize].clear();
                readbacks.push(None);
                continue;
            };
            let bytes = 20 * chunk_count as u64;
            // 读回两段紧邻 args：[0..C) 未选中、[C..2C) 选中，
            // 拼成 [A.., B..]，draw 时按此顺序画（选中置顶）。
            let readback = TrackedBuffer::new(
                device,
                &BufferDescriptor {
                    label: Some("args_sync_readback"),
                    size: bytes * 2,
                    usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                },
            );
            enc.copy_buffer_to_buffer(&src, src_offset, &readback, 0, bytes);
            enc.copy_buffer_to_buffer(&src, src_offset + bytes, &readback, bytes, bytes);
            readbacks.push(Some(readback));
        }
        if readbacks.is_empty() || readbacks.iter().all(Option::is_none) {
            return;
        }
        queue.submit([enc.finish()]);

        // 先全部 map_async，再 poll 一次等全部完成：逐个 poll 会让每个 key
        // 都等一次 GPU 全队列，真机上每帧几十次同步等待 → 帧率骤降。
        let mut pending: Vec<(u8, std::sync::Arc<std::sync::atomic::AtomicBool>)> = Vec::new();
        for key in 0u8..=MAX_KEY {
            let Some(readback) = &readbacks[key as usize] else {
                continue;
            };
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let done2 = done.clone();
            readback.slice(..).map_async(wgpu::MapMode::Read, move |_| {
                done2.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            pending.push((key, done));
        }
        // 等待全部回读完成。device lost 时这里会返回错误：仅告警并继续，
        // 未完成的回读在下方按 done=false 跳过（不阻塞主线程）。
        if let Err(e) = device.poll(wgpu::PollType::wait_indefinitely()) {
            tracing::warn!("[cull] instance readback poll failed: {e}");
        }

        for (key, done) in pending {
            if !done.load(std::sync::atomic::Ordering::SeqCst) {
                continue;
            }
            let Some(readback) = &readbacks[key as usize] else {
                continue;
            };
            let Ok(view) = readback.slice(..).get_mapped_range() else {
                continue;
            };
            // 每 chunk 20B：(index_count=6, instance_count, first_index=0,
            // base_vertex=0, first_instance) → 只留 draw 需要的两个字段。
            let args: Vec<(u32, u32)> = view
                .as_chunks::<20>()
                .0
                .iter()
                .map(|c| {
                    (
                        u32::from_le_bytes([c[4], c[5], c[6], c[7]]),
                        u32::from_le_bytes([c[16], c[17], c[18], c[19]]),
                    )
                })
                .collect();
            drop(view);
            readback.unmap();
            self.per_key_draw_args_cpu[key as usize] = args;
        }
    }

    /// Draw the culled notes：循环 CPU 缓存的 chunk args 直接 `draw_indexed`。
    /// chunks 按输入（=tick）顺序写入，draw 顺序相同，z-order 帧间确定。
    ///
    /// Per-key bind group (@group(1)) is set before each key's draw so the
    /// vertex shader can indirect-read that key's `all_instances` from the
    /// 4-byte visible index. 4 顶点 + 共享 index buffer（顶点 -33%）。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(crate) fn draw_visible_notes(
        &self,
        pass: &mut RenderPass<'_>,
        note_pipeline: &RenderPipeline,
        bind_group: &BindGroup,
        index_buffer: &Buffer,
        key_lo: u8,
        key_hi: u8,
        uniforms: &Uniforms,
    ) -> (u32, u32) {
        let mut commands = 0u32;
        let mut entries = 0u32;
        pass.set_pipeline(note_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.set_index_buffer(index_buffer.slice(..), IndexFormat::Uint32);
        for key in key_lo..=key_hi {
            if uniforms.pr_key_hidden(key) {
                continue;
            }
            let chunks = &self.per_key_draw_args_cpu[key as usize];
            if chunks.is_empty() {
                continue;
            }
            let Some(bg) = self.per_key_all_bind_group(key) else {
                continue;
            };
            if self.local_workspace {
                let Some(layout) = self.frame_key_workspace[key as usize] else {
                    continue;
                };
                let Some(Some(ws)) = self.workspace_slots.get(layout.slot) else {
                    continue;
                };
                let vis_size = u64::from(layout.chunks) * 256 * 4;
                pass.set_bind_group(1, bg, &[]);
                pass.set_vertex_buffer(
                    0,
                    ws.visible
                        .slice(layout.visible_offset..layout.visible_offset + vis_size),
                );
            } else {
                let Some(vis_buf) = &self.per_key_visible_buffers[key as usize] else {
                    continue;
                };
                pass.set_bind_group(1, bg, &[]);
                pass.set_vertex_buffer(0, vis_buf.slice(..));
            }
            // Adreno 驱动的 draw_indexed_indirect 整体失效（真机实测），
            // 用 CPU 读回的 args 直接 draw。instances range 的 start 即
            // first_instance（顶点流索引 = start + instance_index），与
            // indirect args 的语义一致，且属 wgpu 核心行为，无需任何 feature。
            for &(instance_count, first_instance) in chunks {
                if instance_count > 0 {
                    pass.draw_indexed(0..6, 0, first_instance..first_instance + instance_count);
                    commands += 1;
                    entries += 1;
                }
            }
        }
        (commands, entries)
    }

    /// 桌面间接绘制：零回读，每个 key 一次 `multi_draw_indexed_indirect`。
    ///
    /// cull shader 每帧从 args[0] 开始按 chunk 顺序写入本帧 dispatch 的
    /// chunk args（相对 workgroup id），因此 `[0, frame_chunk_counts[key])`
    /// 是连续的、可直接一次提交。逐 chunk 的 `draw_indexed_indirect` 循环在
    /// 全曲视图下会产生约 39 万次命令录制（实测 50ms/帧），multi_draw
    /// 按 key 合并为 128 次（实测 0.02ms），GPU 执行时间不变。
    ///
    /// 安全性：`multi_draw_indexed_indirect` 要求 `INDIRECT_EXECUTION`
    /// downlevel flag；而本路径的 cull dispatch（`dispatch_workgroups_indirect`）
    /// 本身已要求该 flag，故不需要额外能力探测。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(crate) fn draw_visible_notes_indirect(
        &self,
        pass: &mut RenderPass<'_>,
        note_pipeline: &RenderPipeline,
        bind_group: &BindGroup,
        index_buffer: &Buffer,
        key_lo: u8,
        key_hi: u8,
        uniforms: &Uniforms,
    ) -> (u32, u32) {
        let mut commands = 0u32;
        let mut entries = 0u32;
        pass.set_pipeline(note_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.set_index_buffer(index_buffer.slice(..), IndexFormat::Uint32);
        for key in key_lo..=key_hi {
            if uniforms.pr_key_hidden(key) {
                continue;
            }
            let chunk_count = self.frame_chunk_counts[key as usize];
            if chunk_count == 0 {
                continue;
            }
            let Some(bg) = self.per_key_all_bind_group(key) else {
                continue;
            };
            if self.local_workspace {
                let Some(layout) = self.frame_key_workspace[key as usize] else {
                    continue;
                };
                let Some(Some(ws)) = self.workspace_slots.get(layout.slot) else {
                    continue;
                };
                let vis_size = u64::from(layout.chunks) * 256 * 4;
                pass.set_bind_group(1, bg, &[]);
                pass.set_vertex_buffer(
                    0,
                    ws.visible
                        .slice(layout.visible_offset..layout.visible_offset + vis_size),
                );
                let args_buf = &ws.args;
                let args_offset = layout.args_offset;
                pass.multi_draw_indexed_indirect(args_buf, args_offset, chunk_count);
                commands += 1;
                entries += chunk_count;
                if !self.selected_tracks.is_empty() {
                    pass.multi_draw_indexed_indirect(
                        args_buf,
                        args_offset + u64::from(chunk_count) * 20,
                        chunk_count,
                    );
                    commands += 1;
                    entries += chunk_count;
                }
            } else {
                let Some(vis_buf) = &self.per_key_visible_buffers[key as usize] else {
                    continue;
                };
                let Some(args_buf) = &self.per_key_draw_args_buffers[key as usize] else {
                    continue;
                };
                pass.set_bind_group(1, bg, &[]);
                pass.set_vertex_buffer(0, vis_buf.slice(..));
                pass.multi_draw_indexed_indirect(args_buf, 0, chunk_count);
                commands += 1;
                entries += chunk_count;
                if !self.selected_tracks.is_empty() {
                    pass.multi_draw_indexed_indirect(
                        args_buf,
                        u64::from(chunk_count) * 20,
                        chunk_count,
                    );
                    commands += 1;
                    entries += chunk_count;
                }
            }
        }
        (commands, entries)
    }

    // ── LOD 摘要层 ────────────────────────────────────────────────────────
    // 摘要层与原始层共享 cull pipeline / layout / track mask / dispatch args，
    // 各自持有 per-key 数据 buffer、visible 索引、draw args 与 bind group。
    // 数据量小（全曲视图约几十万段），无 tick 桶索引：dispatch 全量 chunk。

    /// 是否至少有一个摘要档位已上传（renderer 选择摘要路径的前提）。
    pub(crate) fn summary_ready(&self) -> bool {
        self.summary_levels.iter().any(|level| level.is_ready())
    }

    /// 指定摘要档位是否已上传（选择档位时逐档回退用）。
    pub(crate) fn summary_level_ready(&self, level: usize) -> bool {
        self.summary_levels.get(level).is_some_and(|l| l.is_ready())
    }

    /// 全量上传所有摘要档位。`summaries[i]` 对应 `SUMMARY_BLOCK_TICKS[i]`。
    pub(crate) fn upload_summary_all(
        &mut self,
        device: &Device,
        queue: &Queue,
        uniform_buffer: &Buffer,
        summaries: &[(Vec<NoteInstance>, [u32; KEY_COUNT + 1])],
    ) -> Result<(), GpuBudgetError> {
        self.ensure_pipeline(device);
        let shared = CullShared {
            uniform_buffer,
            cull_layout: &self.bind_group_layout,
            all_layout: &self.all_bind_group_layout,
            track_mask: &self.track_mask_buffer,
            track_selected: &self.track_selected_buffer,
            dispatch_args: &self.dispatch_args_buffer,
        };
        for (level_idx, (notes, offsets)) in summaries.iter().enumerate() {
            let Some(level) = self.summary_levels.get_mut(level_idx) else {
                break;
            };
            for key in 0u8..=MAX_KEY {
                let start = offsets[key as usize] as usize;
                let end = offsets[key as usize + 1] as usize;
                if let Err(e) = level.upload_key(
                    device,
                    queue,
                    &shared,
                    &self.budget,
                    key,
                    &notes[start..end],
                ) {
                    // 部分上传失败：清空该档，避免新旧数据混用（选择时回退）。
                    level.clear();
                    return Err(e);
                }
            }
        }
        self.notes_dirty = true;
        Ok(())
    }

    /// 增量上传单 key 单档摘要（编辑后重建）。返回 false 表示该档未上传过
    /// （调用方应回退全量摘要上传）。
    pub(crate) fn upload_summary_key(
        &mut self,
        device: &Device,
        queue: &Queue,
        uniform_buffer: &Buffer,
        level: usize,
        key: u8,
        notes: &[NoteInstance],
    ) -> bool {
        self.upload_summary_key_impl(device, queue, uniform_buffer, level, key, notes, true)
    }

    /// 流式首传单 key 单档摘要：不要求该档已有其他 key（首 key 也能建立资源）。
    pub(crate) fn upload_summary_key_initial(
        &mut self,
        device: &Device,
        queue: &Queue,
        uniform_buffer: &Buffer,
        level: usize,
        key: u8,
        notes: &[NoteInstance],
    ) -> bool {
        self.upload_summary_key_impl(device, queue, uniform_buffer, level, key, notes, false)
    }

    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    fn upload_summary_key_impl(
        &mut self,
        device: &Device,
        queue: &Queue,
        uniform_buffer: &Buffer,
        level: usize,
        key: u8,
        notes: &[NoteInstance],
        require_ready: bool,
    ) -> bool {
        self.ensure_pipeline(device);
        let shared = CullShared {
            uniform_buffer,
            cull_layout: &self.bind_group_layout,
            all_layout: &self.all_bind_group_layout,
            track_mask: &self.track_mask_buffer,
            track_selected: &self.track_selected_buffer,
            dispatch_args: &self.dispatch_args_buffer,
        };
        let Some(level_ref) = self.summary_levels.get_mut(level) else {
            return false;
        };
        if require_ready && !level_ref.is_ready() {
            // 该档未启用（全量构建时超段数上限被跳过）：无操作视为成功，
            // 渲染会回退到更细档或原始层。
            return true;
        }
        match level_ref.upload_key(device, queue, &shared, &self.budget, key, notes) {
            Ok(()) => {
                self.notes_dirty = true;
                true
            }
            Err(e) => {
                tracing::error!("[cull] 摘要 key {key} 上传失败：{e}");
                false
            }
        }
    }

    /// Dispatch 摘要层 cull（全量 chunk，无桶索引）。skip 逻辑与原始层一致，
    /// 但切层（`last_cull_level` 不同）时必须重跑。
    pub(crate) fn dispatch_summary(
        &mut self,
        encoder: &mut CommandEncoder,
        queue: &Queue,
        key_lo: u8,
        key_hi: u8,
        level: usize,
        uniforms: &Uniforms,
    ) -> bool {
        if !self.notes_dirty
            && self.last_cull_level == Some(level)
            && self
                .last_cull_uniforms
                .as_ref()
                .is_some_and(|last| culling_relevant_eq(last, uniforms))
        {
            return false;
        }
        if !self.summary_levels.get(level).is_some_and(|l| l.is_ready()) {
            return false;
        }
        let (tick_start, tick_end) = visible_tick_range(uniforms);
        let (_, _, chunk_counts) = {
            let summary = self
                .summary_levels
                .get_mut(level)
                .expect("summary level checked above");
            summary.write_dispatch_info(
                queue,
                &self.dispatch_args_buffer,
                tick_start,
                tick_end,
                uniforms,
            )
        };
        let active_chunks: u32 = (key_lo..=key_hi)
            .filter(|&key| !uniforms.pr_key_hidden(key))
            .map(|key| chunk_counts[key as usize])
            .sum();
        self.last_dispatched_chunks = active_chunks;

        if self.pipeline.is_none() {
            return false;
        }
        if self.local_workspace {
            if active_chunks == 0 {
                self.frame_key_workspace = [None; KEY_COUNT];
                self.last_workspace_slot = None;
                self.last_cull_uniforms = Some(*uniforms);
                self.last_cull_level = Some(level);
                self.notes_dirty = false;
                return true;
            }
            match self.layout_workspace(key_lo, key_hi, &chunk_counts) {
                Ok((slot, layouts)) => {
                    self.frame_key_workspace = layouts;
                    self.last_workspace_slot = Some(slot);
                }
                Err(e) => {
                    tracing::error!("[cull] 摘要局部工作区分配失败：{e}");
                    return false;
                }
            }
        }

        if self.local_workspace {
            let Some(uniform_buffer) = self.uniform_buffer.clone() else {
                tracing::error!("[cull] 摘要局部工作区缺少 uniform buffer");
                return false;
            };
            let mut bgs: Vec<(u8, BindGroup)> = Vec::new();
            {
                let summary = &self.summary_levels[level];
                for key in key_lo..=key_hi {
                    if uniforms.pr_key_hidden(key) || chunk_counts[key as usize] == 0 {
                        continue;
                    }
                    let Some(layout) = self.frame_key_workspace[key as usize] else {
                        continue;
                    };
                    let Some(all_buf) = summary.per_key_buffers[key as usize].as_ref() else {
                        continue;
                    };
                    bgs.push((
                        key,
                        self.create_workspace_bind_group(key, all_buf, layout, &uniform_buffer),
                    ));
                }
            }
            if self.compact_active() {
                let Some(prepass) = self.prepass_pipeline.as_ref() else {
                    tracing::error!("[cull] 缺少 summary prepass pipeline");
                    return false;
                };
                let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                    label: Some("summary_cull_prepass"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(prepass);
                for (key, bg) in &bgs {
                    pass.set_bind_group(0, bg, &[]);
                    let chunks = chunk_counts[*key as usize];
                    if self.use_indirect {
                        pass.dispatch_workgroups_indirect(
                            &self.dispatch_args_buffer,
                            u64::from(*key) * 256,
                        );
                    } else {
                        pass.dispatch_workgroups(chunks.min(65535), chunks.div_ceil(65535), 1);
                    }
                }
                drop(pass);
            }
            let main_pipeline = if self.compact_active() {
                self.compact_pipeline.as_ref()
            } else {
                self.pipeline.as_ref()
            };
            let Some(main_pipeline) = main_pipeline else {
                return false;
            };
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("summary_cull"),
                timestamp_writes: None,
            });
            pass.set_pipeline(main_pipeline);
            for (key, bg) in &bgs {
                pass.set_bind_group(0, bg, &[]);
                let chunks = chunk_counts[*key as usize];
                if self.use_indirect {
                    pass.dispatch_workgroups_indirect(
                        &self.dispatch_args_buffer,
                        u64::from(*key) * 256,
                    );
                } else {
                    pass.dispatch_workgroups(chunks.min(65535), chunks.div_ceil(65535), 1);
                }
            }
            drop(pass);
        } else {
            let mut cull_pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("summary_cull"),
                timestamp_writes: None,
            });
            let Some(pipeline) = &self.pipeline else {
                return false;
            };
            cull_pass.set_pipeline(pipeline);
            let summary = &self.summary_levels[level];
            for key in key_lo..=key_hi {
                if uniforms.pr_key_hidden(key) {
                    continue;
                }
                let chunks = chunk_counts[key as usize];
                if chunks == 0 {
                    continue;
                }
                let Some(bg) = summary.per_key_bind_groups[key as usize].as_ref() else {
                    continue;
                };
                cull_pass.set_bind_group(0, bg, &[]);
                if self.use_indirect {
                    cull_pass
                        .dispatch_workgroups_indirect(&self.dispatch_args_buffer, key as u64 * 256);
                } else {
                    cull_pass.dispatch_workgroups(chunks.min(65535), chunks.div_ceil(65535), 1);
                }
            }
            drop(cull_pass);
        }

        self.last_cull_uniforms = Some(*uniforms);
        self.last_cull_level = Some(level);
        self.notes_dirty = false;
        true
    }

    /// 绘制摘要层：per-key 一次 multi_draw（与原始层 indirect 路径相同）。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(crate) fn draw_summary_indirect(
        &self,
        pass: &mut RenderPass<'_>,
        note_pipeline: &RenderPipeline,
        bind_group: &BindGroup,
        index_buffer: &Buffer,
        key_lo: u8,
        key_hi: u8,
        level: usize,
        uniforms: &Uniforms,
    ) -> (u32, u32) {
        let Some(summary) = self.summary_levels.get(level) else {
            return (0, 0);
        };
        let mut commands = 0u32;
        let mut entries = 0u32;
        pass.set_pipeline(note_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.set_index_buffer(index_buffer.slice(..), IndexFormat::Uint32);
        for key in key_lo..=key_hi {
            if uniforms.pr_key_hidden(key) {
                continue;
            }
            let chunk_count = summary.frame_chunks[key as usize];
            if chunk_count == 0 {
                continue;
            }
            let Some(bg) = &summary.per_key_all_bind_groups[key as usize] else {
                continue;
            };
            pass.set_bind_group(1, bg, &[]);
            if self.local_workspace {
                let Some(layout) = self.frame_key_workspace[key as usize] else {
                    continue;
                };
                let Some(Some(ws)) = self.workspace_slots.get(layout.slot) else {
                    continue;
                };
                let vis_size = u64::from(layout.chunks) * 256 * 4;
                pass.set_vertex_buffer(
                    0,
                    ws.visible
                        .slice(layout.visible_offset..layout.visible_offset + vis_size),
                );
                pass.multi_draw_indexed_indirect(&ws.args, layout.args_offset, chunk_count);
                commands += 1;
                entries += chunk_count;
                if !self.selected_tracks.is_empty() {
                    pass.multi_draw_indexed_indirect(
                        &ws.args,
                        layout.args_offset + u64::from(chunk_count) * 20,
                        chunk_count,
                    );
                    commands += 1;
                    entries += chunk_count;
                }
            } else {
                let Some(vis_buf) = &summary.per_key_visible_buffers[key as usize] else {
                    continue;
                };
                let Some(args_buf) = &summary.per_key_draw_args_buffers[key as usize] else {
                    continue;
                };
                pass.set_vertex_buffer(0, vis_buf.slice(..));
                pass.multi_draw_indexed_indirect(args_buf, 0, chunk_count);
                commands += 1;
                entries += chunk_count;
                if !self.selected_tracks.is_empty() {
                    pass.multi_draw_indexed_indirect(
                        args_buf,
                        u64::from(chunk_count) * 20,
                        chunk_count,
                    );
                    commands += 1;
                    entries += chunk_count;
                }
            }
        }
        (commands, entries)
    }
}
