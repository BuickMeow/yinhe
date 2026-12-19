//! 摘要层（LOD）GPU 资源：每个档位持有与原始层同构的 per-key buffers。
//!
//! 摘要层复用 `cull.wgsl`（同样的 visible 判定 / 前缀和 / 稀疏槽输出），
//! 区别只是数据量小、没有 tick 桶索引（全量 dispatch：摘要只在 ppu 很小、
//! 视口覆盖大部分时间轴时启用）。
//!
//! 与原始层共享的 GPU 资源（uniform、bind group layout、track mask、
//! dispatch args）通过 [`CullShared`] 传入。

use wgpu::*;
use yinhe_types::KEY_COUNT;

use crate::resource::{GpuBudget, GpuBudgetError, TrackedBuffer};
use crate::vertex::NoteInstance;

use super::KeyBucketIndex;

/// CullState 与摘要层共享的 GPU 资源。
pub(crate) struct CullShared<'a> {
    pub uniform_buffer: &'a Buffer,
    pub cull_layout: &'a BindGroupLayout,
    pub all_layout: &'a BindGroupLayout,
    pub track_mask: &'a TrackedBuffer,
    pub track_selected: &'a TrackedBuffer,
    pub dispatch_args: &'a TrackedBuffer,
}

/// 摘要层的 workgroup/chunk 大小，与 cull.wgsl 的 @workgroup_size 一致。
pub(crate) const SUMMARY_CHUNK: u64 = 256;

/// 每 key、每档摘要的非空块位图：块号 = 摘要段起点 / block_ticks。
///
/// 只记录「该块是否存在摘要段」，体积 ≈ (最大块号/8) 字节；用于增量编辑时
/// 在 GPU 摘要数组里定位受影响块段的索引（count_before）并合并脏块范围。
#[derive(Clone, Debug, Default)]
pub(crate) struct BlockPresence {
    words: Vec<u64>,
}

impl BlockPresence {
    pub(crate) fn from_summary(notes: &[NoteInstance], block_ticks: u32) -> Self {
        let mut p = Self::default();
        let block = block_ticks.max(1);
        for n in notes {
            p.set(n.start_tick / block);
        }
        p
    }

    pub(crate) fn clear(&mut self) {
        self.words.clear();
    }

    #[inline]
    fn ensure(&mut self, block: u32) {
        let word = block as usize / 64;
        if word >= self.words.len() {
            self.words.resize(word + 1, 0);
        }
    }

    #[inline]
    pub(crate) fn set(&mut self, block: u32) {
        self.ensure(block);
        self.words[block as usize / 64] |= 1u64 << (block % 64);
    }

    pub(crate) fn clear_range(&mut self, lo: u32, hi: u32) {
        if lo > hi || self.words.is_empty() {
            return;
        }
        let hi = hi.min((self.words.len() * 64 - 1) as u32);
        if lo > hi {
            return;
        }
        for block in lo..=hi {
            let idx = block as usize;
            self.words[idx / 64] &= !(1u64 << (idx % 64));
        }
    }

    /// 小于 `block` 的已置位块数（即该块段在摘要数组中的起始下标）。
    pub(crate) fn count_before(&self, block: u32) -> usize {
        let idx = block as usize;
        let full_words = (idx / 64).min(self.words.len());
        let mut count: usize = self.words[..full_words]
            .iter()
            .map(|w| w.count_ones() as usize)
            .sum();
        if full_words < self.words.len() && !idx.is_multiple_of(64) {
            count += (self.words[full_words] & ((1u64 << (idx % 64)) - 1)).count_ones() as usize;
        }
        count
    }

    pub(crate) fn count_range(&self, lo: u32, hi: u32) -> usize {
        if lo > hi {
            return 0;
        }
        self.count_before(hi.saturating_add(1)) - self.count_before(lo)
    }
}

/// 一个摘要档位的全部 per-key GPU 资源。
pub(crate) struct SummaryLevel {
    /// 是否支持间接绘制（不支持时 args 缓冲不能带 INDIRECT usage）。
    indirect_execution: bool,
    /// D 架构：全曲摘要常驻，可见索引/args 共用 CullState 的局部候选工作区；
    /// 不再为每 key 分配全曲可见索引和 args 缓冲。
    local_workspace: bool,
    pub(crate) per_key_buffers: Vec<Option<TrackedBuffer>>,
    pub(crate) per_key_visible_buffers: Vec<Option<TrackedBuffer>>,
    pub(crate) per_key_draw_args_buffers: Vec<Option<TrackedBuffer>>,
    pub(crate) per_key_bind_groups: Vec<Option<BindGroup>>,
    pub(crate) per_key_all_bind_groups: Vec<Option<BindGroup>>,
    pub(crate) per_key_counts: [u32; KEY_COUNT],
    /// 每 key 的总 chunk 数（buffer 容量单位）。
    pub(crate) per_key_chunks: [u32; KEY_COUNT],
    /// 本帧实际 dispatch 的 chunk 数（桶索引裁剪后），draw 的 multi_draw
    /// count 用它；args 每帧从 0 开始写。
    pub(crate) frame_chunks: [u32; KEY_COUNT],
    /// 每 key 的 tick 桶索引：只 dispatch 与视口相交的 chunk（与原始层同款）。
    pub(crate) bucket_indexes: Vec<Option<KeyBucketIndex>>,
    /// 本档块宽 tick（增量摘要按块定位）。
    pub(crate) block_ticks: u32,
    /// 每 key 非空块位图（增量编辑定位摘要段下标）。
    pub(crate) block_presence: Vec<BlockPresence>,
}

impl SummaryLevel {
    /// 默认按「支持间接绘制」创建（测试用）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn new() -> Self {
        Self::new_with_caps(crate::GpuCaps::default())
    }

    pub(crate) fn new_with_caps(caps: crate::GpuCaps) -> Self {
        Self::new_with_caps_mode(caps, false, 4096)
    }

    pub(crate) fn new_with_caps_mode(
        caps: crate::GpuCaps,
        local_workspace: bool,
        block_ticks: u32,
    ) -> Self {
        let indirect_execution = caps.indirect_execution;
        Self {
            indirect_execution,
            local_workspace,
            per_key_buffers: (0..KEY_COUNT).map(|_| None).collect(),
            per_key_visible_buffers: (0..KEY_COUNT).map(|_| None).collect(),
            per_key_draw_args_buffers: (0..KEY_COUNT).map(|_| None).collect(),
            per_key_bind_groups: (0..KEY_COUNT).map(|_| None).collect(),
            per_key_all_bind_groups: (0..KEY_COUNT).map(|_| None).collect(),
            per_key_counts: [0; KEY_COUNT],
            per_key_chunks: [0; KEY_COUNT],
            frame_chunks: [0; KEY_COUNT],
            bucket_indexes: (0..KEY_COUNT).map(|_| None).collect(),
            block_ticks: block_ticks.max(1),
            block_presence: (0..KEY_COUNT).map(|_| BlockPresence::default()).collect(),
        }
    }

    /// 是否至少有一个 key 已上传（选择该层的前提）。
    pub(crate) fn is_ready(&self) -> bool {
        self.per_key_all_bind_groups.iter().any(|bg| bg.is_some())
    }

    pub(crate) fn clear(&mut self) {
        for buf in self
            .per_key_buffers
            .iter_mut()
            .chain(self.per_key_visible_buffers.iter_mut())
            .chain(self.per_key_draw_args_buffers.iter_mut())
        {
            buf.take();
        }
        self.per_key_bind_groups.fill(None);
        self.per_key_all_bind_groups.fill(None);
        self.per_key_counts.fill(0);
        self.per_key_chunks.fill(0);
        self.frame_chunks.fill(0);
        self.bucket_indexes.fill(None);
        for p in &mut self.block_presence {
            p.clear();
        }
    }

    /// 上传单 key 的摘要段（空则释放该 key 的资源）。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(crate) fn upload_key(
        &mut self,
        device: &Device,
        queue: &Queue,
        shared: &CullShared<'_>,
        budget: &GpuBudget,
        key: u8,
        notes: &[NoteInstance],
    ) -> Result<(), GpuBudgetError> {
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
            self.per_key_chunks[key as usize] = 0;
            self.frame_chunks[key as usize] = 0;
            self.bucket_indexes[key as usize] = None;
            self.block_presence[key as usize].clear();
            return Ok(());
        }

        let needed = notes.len() as u64 * std::mem::size_of::<NoteInstance>() as u64;
        let chunk_total = (notes.len() as u64).div_ceil(SUMMARY_CHUNK).max(1);

        if self.local_workspace {
            let need_recreate = match &self.per_key_buffers[key as usize] {
                None => true,
                Some(buf) => buf.size() < needed,
            };
            if need_recreate {
                self.per_key_buffers[key as usize].take();
                let all_size = needed.max(4096);
                budget.reserve(all_size)?;
                let all_buf = TrackedBuffer::new(
                    device,
                    &BufferDescriptor {
                        label: Some("summary_notes_key"),
                        size: all_size,
                        usage: BufferUsages::STORAGE
                            | BufferUsages::COPY_SRC
                            | BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    },
                );
                self.per_key_buffers[key as usize] = Some(all_buf);
                if let Some(all_buf) = &self.per_key_buffers[key as usize] {
                    self.per_key_all_bind_groups[key as usize] =
                        Some(device.create_bind_group(&BindGroupDescriptor {
                            label: Some("summary_all_bind_group"),
                            layout: shared.all_layout,
                            entries: &[BindGroupEntry {
                                binding: 0,
                                resource: all_buf.as_entire_binding(),
                            }],
                        }));
                }
            }
            if let Some(buf) = &self.per_key_buffers[key as usize] {
                queue.write_buffer(buf, 0, bytemuck::cast_slice(notes));
            }
            self.per_key_counts[key as usize] = notes.len() as u32;
            self.per_key_chunks[key as usize] = chunk_total as u32;
            self.bucket_indexes[key as usize] = Some(KeyBucketIndex::build(notes));
            self.block_presence[key as usize] =
                BlockPresence::from_summary(notes, self.block_ticks);
            return Ok(());
        }

        let vis_size = chunk_total * SUMMARY_CHUNK * std::mem::size_of::<u32>() as u64;
        // 两段 args（未选中 + 选中），每 chunk 40B。
        let args_size = chunk_total * 40;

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
            for buf in [
                &mut self.per_key_buffers[key as usize],
                &mut self.per_key_visible_buffers[key as usize],
                &mut self.per_key_draw_args_buffers[key as usize],
            ] {
                buf.take();
            }
            let all_size = needed.max(4096);
            budget.reserve(all_size + vis_size + args_size)?;
            let all_buf = TrackedBuffer::new(
                device,
                &BufferDescriptor {
                    label: Some("summary_notes_key"),
                    size: all_size,
                    usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
            );
            let vis_buf = TrackedBuffer::new(
                device,
                &BufferDescriptor {
                    label: Some("summary_visible_key"),
                    size: vis_size,
                    usage: BufferUsages::STORAGE
                        | BufferUsages::VERTEX
                        | BufferUsages::COPY_SRC
                        | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
            );
            let args_buf = TrackedBuffer::new(
                device,
                &BufferDescriptor {
                    label: Some("summary_draw_args_key"),
                    size: args_size,
                    usage: if self.indirect_execution {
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
            self.per_key_buffers[key as usize] = Some(all_buf);
            self.per_key_visible_buffers[key as usize] = Some(vis_buf);
            self.per_key_draw_args_buffers[key as usize] = Some(args_buf);
            self.recreate_bind_groups(device, shared, key);
        }

        if let Some(buf) = &self.per_key_buffers[key as usize] {
            queue.write_buffer(buf, 0, bytemuck::cast_slice(notes));
        }
        self.per_key_counts[key as usize] = notes.len() as u32;
        self.per_key_chunks[key as usize] = chunk_total as u32;
        self.bucket_indexes[key as usize] = Some(KeyBucketIndex::build(notes));
        self.block_presence[key as usize] = BlockPresence::from_summary(notes, self.block_ticks);
        Ok(())
    }

    fn recreate_bind_groups(&mut self, device: &Device, shared: &CullShared<'_>, key: u8) {
        let Some(all_buf) = &self.per_key_buffers[key as usize] else {
            return;
        };
        if self.local_workspace {
            self.per_key_all_bind_groups[key as usize] =
                Some(device.create_bind_group(&BindGroupDescriptor {
                    label: Some("summary_all_bind_group"),
                    layout: shared.all_layout,
                    entries: &[BindGroupEntry {
                        binding: 0,
                        resource: all_buf.as_entire_binding(),
                    }],
                }));
            return;
        }
        let Some(vis_buf) = &self.per_key_visible_buffers[key as usize] else {
            return;
        };
        let Some(args_buf) = &self.per_key_draw_args_buffers[key as usize] else {
            return;
        };
        self.per_key_bind_groups[key as usize] =
            Some(device.create_bind_group(&BindGroupDescriptor {
                label: Some("summary_cull_bind_group"),
                layout: shared.cull_layout,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: shared.uniform_buffer.as_entire_binding(),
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
                            buffer: shared.dispatch_args,
                            offset: key as u64 * 256,
                            size: std::num::NonZeroU64::new(256),
                        }),
                    },
                    BindGroupEntry {
                        binding: 5,
                        resource: shared.track_mask.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 6,
                        resource: shared.track_selected.as_entire_binding(),
                    },
                ],
            }));
        self.per_key_all_bind_groups[key as usize] =
            Some(device.create_bind_group(&BindGroupDescriptor {
                label: Some("summary_all_bind_group"),
                layout: shared.all_layout,
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: all_buf.as_entire_binding(),
                }],
            }));
    }

    /// 把本帧各 key 的 dispatch 参数写入共享 dispatch args buffer。
    ///
    /// 用 tick 桶索引把 dispatch 限制在视口相交的 chunk（与原始层同款）：
    /// 细档（2/4/8）全量段数可达千万，逐帧全量 dispatch 的 compute 成本
    /// 会让放大到局部时反而比原始层慢。`tick_start/tick_end` 由调用方用
    /// `visible_tick_range(uniforms)` 计算。
    pub(crate) fn write_dispatch_info(
        &mut self,
        queue: &Queue,
        dispatch_args: &TrackedBuffer,
        tick_start: u32,
        tick_end: u32,
        uniforms: &crate::vertex::Uniforms,
    ) -> (u32, u32, [u32; KEY_COUNT]) {
        let mut info = [0u32; KEY_COUNT * 64];
        let mut chunk_counts = [0u32; KEY_COUNT];
        let mut dispatched_keys = 0u32;
        let mut total_chunks = 0u32;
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
            let chunks = c_hi - c_lo;
            self.frame_chunks[key] = chunks;
            chunk_counts[key] = chunks;
            if chunks > 0 {
                dispatched_keys += 1;
                total_chunks += chunks;
            }
            info[slot] = chunks.min(65535);
            info[slot + 1] = chunks.div_ceil(65535);
            info[slot + 2] = 1;
            info[slot + 3] = self.per_key_counts[key];
            info[slot + 4] = c_lo;
            info[slot + 5] = chunks;
        }
        queue.write_buffer(dispatch_args, 0, bytemuck::cast_slice(&info));
        (dispatched_keys, total_chunks, chunk_counts)
    }
}

/// 单段摘要替换：把旧数组 `[old_index, old_index + old_len)` 换成 `new_segments`。
#[derive(Debug)]
pub(crate) struct KeySummaryPatch {
    pub old_index: u32,
    pub old_len: u32,
    pub new_segments: Vec<NoteInstance>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SummaryPatchStats {
    pub write_bytes: u64,
    pub write_calls: u32,
    pub copy_bytes: u64,
    pub copy_calls: u32,
}

pub(crate) enum PatchError {
    Budget(GpuBudgetError),
    MissingBuffer,
}

impl From<GpuBudgetError> for PatchError {
    fn from(e: GpuBudgetError) -> Self {
        Self::Budget(e)
    }
}

impl SummaryLevel {
    /// 增量替换单 key 的多段摘要。
    ///
    /// patches 必须按 `old_index` 升序、互不重叠；`new_total` 是替换后的总段数。
    /// 段数不变时直接按偏移写入；段数变化时新建同 key 摘要 buffer，经 GPU
    /// 拷贝保留未变段并写入新段（旧 buffer 在提交后释放），不重传整段。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(crate) fn apply_key_patches(
        &mut self,
        device: &Device,
        queue: &Queue,
        shared: &CullShared<'_>,
        budget: &GpuBudget,
        key: u8,
        new_total: u32,
        patches: &[KeySummaryPatch],
    ) -> Result<SummaryPatchStats, PatchError> {
        let mut stats = SummaryPatchStats::default();
        let idx = key as usize;
        let old_total = self.per_key_counts[idx];

        if new_total == 0 {
            self.per_key_buffers[idx].take();
            self.per_key_visible_buffers[idx].take();
            self.per_key_draw_args_buffers[idx].take();
            self.per_key_bind_groups[idx] = None;
            self.per_key_all_bind_groups[idx] = None;
            self.per_key_counts[idx] = 0;
            self.per_key_chunks[idx] = 0;
            self.frame_chunks[idx] = 0;
            self.bucket_indexes[idx] = None;
            return Ok(stats);
        }

        let same_counts = new_total == old_total
            && patches
                .iter()
                .all(|p| p.new_segments.len() as u32 == p.old_len);
        if same_counts {
            let Some(buf) = &self.per_key_buffers[idx] else {
                return Err(PatchError::MissingBuffer);
            };
            for p in patches {
                if p.new_segments.is_empty() {
                    continue;
                }
                queue.write_buffer(
                    buf.inner(),
                    u64::from(p.old_index) * std::mem::size_of::<NoteInstance>() as u64,
                    bytemuck::cast_slice(&p.new_segments),
                );
                stats.write_bytes +=
                    p.new_segments.len() as u64 * std::mem::size_of::<NoteInstance>() as u64;
                stats.write_calls += 1;
                if let Some(index) = self.bucket_indexes[idx].as_mut() {
                    let chunk_lo = p.old_index / 256;
                    let chunk_hi = (p.old_index + p.new_segments.len() as u32 - 1) / 256;
                    let min_start = p
                        .new_segments
                        .iter()
                        .map(|n| n.start_tick())
                        .min()
                        .unwrap_or(0);
                    let max_end = p
                        .new_segments
                        .iter()
                        .map(|n| n.end_tick())
                        .max()
                        .unwrap_or(0);
                    index.expand_conservative(chunk_lo, chunk_hi, min_start, max_end);
                }
            }
            return Ok(stats);
        }

        let new_size = (new_total as u64 * std::mem::size_of::<NoteInstance>() as u64).max(4096);
        budget.reserve(new_size)?;
        let new_buf = TrackedBuffer::new(
            device,
            &BufferDescriptor {
                label: Some("summary_notes_key"),
                size: new_size,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        );
        let old_buf = self.per_key_buffers[idx].take();

        // 段数变化后 chunk 边界重排：保守重建 chunk 级索引（全 key dispatch）。
        let chunk_total = new_total.div_ceil(SUMMARY_CHUNK as u32);
        let vis_size = u64::from(chunk_total) * SUMMARY_CHUNK * 4;
        let args_size = u64::from(chunk_total) * 40;
        if !self.local_workspace {
            let need_vis = self.per_key_visible_buffers[idx]
                .as_ref()
                .is_none_or(|b| b.size() < vis_size);
            if need_vis {
                self.per_key_visible_buffers[idx].take();
                budget.reserve(vis_size)?;
                self.per_key_visible_buffers[idx] = Some(TrackedBuffer::new(
                    device,
                    &BufferDescriptor {
                        label: Some("summary_visible_key"),
                        size: vis_size,
                        usage: BufferUsages::STORAGE
                            | BufferUsages::VERTEX
                            | BufferUsages::COPY_SRC
                            | BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    },
                ));
            }
            let need_args = self.per_key_draw_args_buffers[idx]
                .as_ref()
                .is_none_or(|b| b.size() < args_size);
            if need_args {
                self.per_key_draw_args_buffers[idx].take();
                budget.reserve(args_size)?;
                self.per_key_draw_args_buffers[idx] = Some(TrackedBuffer::new(
                    device,
                    &BufferDescriptor {
                        label: Some("summary_draw_args_key"),
                        size: args_size,
                        usage: if self.indirect_execution {
                            BufferUsages::STORAGE
                                | BufferUsages::INDIRECT
                                | BufferUsages::COPY_SRC
                                | BufferUsages::COPY_DST
                        } else {
                            BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST
                        },
                        mapped_at_creation: false,
                    },
                ));
            }
        }

        self.per_key_buffers[idx] = Some(new_buf);
        if self.local_workspace {
            let all_buf = self.per_key_buffers[idx].as_ref().expect("just set");
            self.per_key_all_bind_groups[idx] =
                Some(device.create_bind_group(&BindGroupDescriptor {
                    label: Some("summary_all_bind_group"),
                    layout: shared.all_layout,
                    entries: &[BindGroupEntry {
                        binding: 0,
                        resource: all_buf.as_entire_binding(),
                    }],
                }));
        } else {
            // 摘要 args 与可见缓冲尺寸随 chunk 数重排，统一重建 bind group。
            // 复用 recreate_bind_groups 会重建可见/args 引用；尺寸不足已在上方补齐。
            self.recreate_bind_groups(device, shared, key);
        }

        let new_buf_ref = self.per_key_buffers[idx]
            .as_ref()
            .expect("just set")
            .inner();
        let mut enc = device.create_command_encoder(&Default::default());
        let mut old_pos = 0u32;
        let mut new_pos = 0u32;
        let mut copy_plan: Vec<(u32, u32, u32)> = Vec::new();
        for p in patches {
            let p_start = p.old_index.min(old_total);
            let p_end = (p.old_index + p.old_len).min(old_total);
            if p_start > old_pos {
                copy_plan.push((old_pos, new_pos, p_start - old_pos));
                new_pos += p_start - old_pos;
            }
            old_pos = p_end;
            if !p.new_segments.is_empty() {
                queue.write_buffer(
                    new_buf_ref,
                    u64::from(new_pos) * std::mem::size_of::<NoteInstance>() as u64,
                    bytemuck::cast_slice(&p.new_segments),
                );
                stats.write_bytes +=
                    p.new_segments.len() as u64 * std::mem::size_of::<NoteInstance>() as u64;
                stats.write_calls += 1;
                new_pos += p.new_segments.len() as u32;
            }
        }
        if old_pos < old_total {
            copy_plan.push((old_pos, new_pos, old_total - old_pos));
            new_pos += old_total - old_pos;
        }
        debug_assert_eq!(new_pos, new_total, "摘要替换拷贝长度必须覆盖新数组");
        if !copy_plan.is_empty() {
            let Some(old) = old_buf.as_ref() else {
                return Err(PatchError::MissingBuffer);
            };
            for (old_off, new_off, len) in copy_plan {
                let size = u64::from(len) * std::mem::size_of::<NoteInstance>() as u64;
                enc.copy_buffer_to_buffer(
                    old.inner(),
                    u64::from(old_off) * std::mem::size_of::<NoteInstance>() as u64,
                    new_buf_ref,
                    u64::from(new_off) * std::mem::size_of::<NoteInstance>() as u64,
                    size,
                );
                stats.copy_bytes += size;
                stats.copy_calls += 1;
            }
            queue.submit([enc.finish()]);
        }
        drop(old_buf);
        self.per_key_counts[idx] = new_total;
        self.per_key_chunks[idx] = chunk_total;
        self.frame_chunks[idx] = 0;
        self.bucket_indexes[idx] = Some(KeyBucketIndex::full(chunk_total));
        Ok(stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_resets_all_state() {
        let mut level = SummaryLevel::new();
        level.per_key_counts[3] = 10;
        level.per_key_chunks[3] = 1;
        level.clear();
        assert!(!level.is_ready());
        assert_eq!(level.per_key_counts[3], 0);
        assert_eq!(level.per_key_chunks[3], 0);
    }
}
