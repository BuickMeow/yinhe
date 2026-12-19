//! 原始音符层的每键 GPU 资源：数据/可见索引/args 缓冲、bind group、tick 桶索引、
//! 本帧 dispatch chunk 数与 CPU args 缓存，以及原始层上传/编辑替换规则。
//!
//! D 模式下仅保留常驻 all_notes；可见索引与 args 由局部工作区提供。全驻留
//! 分支保留到消费者清点完成并移除（阶段 6）。

use wgpu::*;
use yinhe_types::KEY_COUNT;

use crate::cull::bucket::KeyBucketIndex;
use crate::resource::{GpuBudgetError, TrackedBuffer};
use crate::vertex::NoteInstance;

use super::shared::CullShared;
use super::state::edit::{GpuEditStats, RawEditPlan, plan};
use plan::inst_size;

fn key_index(key: impl TryInto<usize>) -> usize {
    key.try_into().ok().expect("valid key index")
}

fn write_inserted_spans(
    queue: &Queue,
    buf: &Buffer,
    inserted: &[(u32, NoteInstance)],
) -> (u64, u32) {
    let mut bytes = 0u64;
    let mut calls = 0u32;
    let mut i = 0usize;
    while i < inserted.len() {
        let start_rank = inserted[i].0;
        let mut j = i + 1;
        while j < inserted.len() && inserted[j].0 == inserted[j - 1].0 + 1 {
            j += 1;
        }
        let insts: Vec<NoteInstance> = inserted[i..j].iter().map(|(_, x)| *x).collect();
        let len = insts.len() as u64 * inst_size();
        queue.write_buffer(
            buf,
            u64::from(start_rank) * inst_size(),
            bytemuck::cast_slice(&insts),
        );
        bytes += len;
        calls += 1;
        i = j;
    }
    (bytes, calls)
}

pub(crate) struct RawLayer {
    per_key_bind_groups: Vec<Option<BindGroup>>,
    per_key_all_bind_groups: Vec<Option<BindGroup>>,
    per_key_buffers: Vec<Option<TrackedBuffer>>,
    per_key_visible_buffers: Vec<Option<TrackedBuffer>>,
    per_key_draw_args_buffers: Vec<Option<TrackedBuffer>>,
    per_key_draw_args_cpu: Vec<Vec<(u32, u32)>>,
    per_key_counts: [u32; KEY_COUNT],
    bucket_indexes: Vec<Option<KeyBucketIndex>>,
    compact_key: [bool; KEY_COUNT],
    frame_chunk_counts: [u32; KEY_COUNT],
}

impl RawLayer {
    pub(crate) fn new() -> Self {
        Self {
            per_key_bind_groups: (0..KEY_COUNT).map(|_| None).collect(),
            per_key_all_bind_groups: (0..KEY_COUNT).map(|_| None).collect(),
            per_key_buffers: (0..KEY_COUNT).map(|_| None).collect(),
            per_key_visible_buffers: (0..KEY_COUNT).map(|_| None).collect(),
            per_key_draw_args_buffers: (0..KEY_COUNT).map(|_| None).collect(),
            per_key_draw_args_cpu: (0..KEY_COUNT).map(|_| Vec::new()).collect(),
            per_key_counts: [0; KEY_COUNT],
            bucket_indexes: (0..KEY_COUNT).map(|_| None).collect(),
            compact_key: [false; KEY_COUNT],
            frame_chunk_counts: [0; KEY_COUNT],
        }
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
        self.compact_key.fill(false);
        self.frame_chunk_counts.fill(0);
        self.bucket_indexes.fill(None);
        self.per_key_draw_args_cpu.iter_mut().for_each(Vec::clear);
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.per_key_all_bind_groups.iter().any(|bg| bg.is_some())
    }

    pub(crate) fn buffer(&self, key: impl TryInto<usize>) -> Option<&TrackedBuffer> {
        self.per_key_buffers.get(key_index(key))?.as_ref()
    }

    pub(crate) fn visible_buffer(&self, key: impl TryInto<usize>) -> Option<&TrackedBuffer> {
        self.per_key_visible_buffers.get(key_index(key))?.as_ref()
    }

    pub(crate) fn draw_args_buffer(&self, key: impl TryInto<usize>) -> Option<&TrackedBuffer> {
        self.per_key_draw_args_buffers.get(key_index(key))?.as_ref()
    }

    pub(crate) fn all_bind_group(&self, key: impl TryInto<usize>) -> Option<&BindGroup> {
        self.per_key_all_bind_groups.get(key_index(key))?.as_ref()
    }

    pub(crate) fn cull_bind_group(&self, key: impl TryInto<usize>) -> Option<&BindGroup> {
        self.per_key_bind_groups.get(key_index(key))?.as_ref()
    }

    pub(crate) fn count(&self, key: impl TryInto<usize>) -> u32 {
        self.per_key_counts[key_index(key)]
    }

    #[cfg(test)]
    pub(crate) fn bucket_index(&self, key: impl TryInto<usize>) -> Option<&KeyBucketIndex> {
        self.bucket_indexes.get(key_index(key))?.as_ref()
    }

    pub(crate) fn compact_key(&self, key: impl TryInto<usize>) -> bool {
        self.compact_key[key_index(key)]
    }

    pub(crate) fn frame_chunks(&self, key: impl TryInto<usize>) -> u32 {
        self.frame_chunk_counts[key_index(key)]
    }

    pub(crate) fn draw_args_cpu(&self, key: impl TryInto<usize>) -> &[(u32, u32)] {
        &self.per_key_draw_args_cpu[key_index(key)]
    }

    pub(crate) fn clear_draw_args_cpu(&mut self, key: impl TryInto<usize>) {
        self.per_key_draw_args_cpu[key_index(key)].clear();
    }

    pub(crate) fn set_draw_args_cpu(&mut self, key: u8, args: Vec<(u32, u32)>) {
        self.per_key_draw_args_cpu[key as usize] = args;
    }

    /// 写本帧各 key dispatch args，并记录每 key 的候选 chunk 数；返回该数组。
    pub(crate) fn write_dispatch_info(
        &mut self,
        queue: &Queue,
        dispatch_args: &TrackedBuffer,
        tick_start: u32,
        tick_end: u32,
        uniforms: &crate::vertex::Uniforms,
    ) -> [u32; KEY_COUNT] {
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
        queue.write_buffer(dispatch_args, 0, bytemuck::cast_slice(&info));
        chunk_counts
    }

    /// 全量/单 key 上传（空 key 释放资源）；调用方负责 cull pipeline 初始化与脏标记。
    pub(crate) fn upload_key(
        &mut self,
        device: &Device,
        queue: &Queue,
        shared: &CullShared,
        key: u8,
        notes: &[NoteInstance],
    ) -> Result<(), GpuBudgetError> {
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
            self.compact_key[key as usize] = false;
            self.per_key_draw_args_cpu[key as usize].clear();
            self.frame_chunk_counts[key as usize] = 0;
            self.bucket_indexes[key as usize] = None;
            return Ok(());
        }
        let has_dup_geometry = notes
            .windows(2)
            .any(|w| w[0].start_tick() == w[1].start_tick() && w[0].end_tick() == w[1].end_tick());
        self.compact_key[key as usize] = has_dup_geometry;
        let needed = notes.len() as u64 * std::mem::size_of::<NoteInstance>() as u64;
        let chunk_total = (notes.len() as u64).div_ceil(256).max(1);

        if shared.local_workspace {
            let need_recreate = match &self.per_key_buffers[key as usize] {
                None => true,
                Some(buf) => buf.size() < needed,
            };
            if need_recreate {
                self.per_key_buffers[key as usize].take();
                let all_size = needed.max(4096);
                shared.budget.reserve(all_size)?;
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
                let all_bg = shared.create_all_bind_group(&all_buf);
                self.per_key_buffers[key as usize] = Some(all_buf);
                self.per_key_all_bind_groups[key as usize] = Some(all_bg);
            }
            let index = {
                if let Some(ref buf) = self.per_key_buffers[key as usize] {
                    queue.write_buffer(buf, 0, bytemuck::cast_slice(notes));
                }
                KeyBucketIndex::build(notes)
            };
            self.per_key_counts[key as usize] = notes.len() as u32;
            self.bucket_indexes[key as usize] = Some(index);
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
            for buf in [
                &mut self.per_key_buffers[key as usize],
                &mut self.per_key_visible_buffers[key as usize],
                &mut self.per_key_draw_args_buffers[key as usize],
            ] {
                buf.take();
            }

            let all_size = needed.max(4096);
            shared.budget.reserve(all_size + vis_size + args_size)?;
            let all_buf = TrackedBuffer::new(
                device,
                &BufferDescriptor {
                    label: Some("all_notes_key"),
                    size: all_size,
                    usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
            );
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
            let args_buf = TrackedBuffer::new(
                device,
                &BufferDescriptor {
                    label: Some("draw_args_key"),
                    size: args_size,
                    usage: if shared.use_indirect {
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
            let cull_bg = shared.create_full_cull_bind_group(key, &all_buf, &vis_buf, &args_buf);
            let all_bg = shared.create_all_bind_group(&all_buf);
            self.per_key_buffers[key as usize] = Some(all_buf);
            self.per_key_visible_buffers[key as usize] = Some(vis_buf);
            self.per_key_draw_args_buffers[key as usize] = Some(args_buf);
            self.per_key_bind_groups[key as usize] = Some(cull_bg);
            self.per_key_all_bind_groups[key as usize] = Some(all_bg);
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
        self.bucket_indexes[key as usize] = Some(index);
        Ok(())
    }

    /// 应用纯规划出的原始层编辑（直接写变化项，或新 buffer + 拷贝未变段）。
    pub(crate) fn apply_edit_plan(
        &mut self,
        device: &Device,
        queue: &Queue,
        shared: &CullShared,
        key: u8,
        plan: RawEditPlan,
    ) -> Option<GpuEditStats> {
        let ki = key as usize;
        let mut stats = GpuEditStats::default();
        match plan {
            RawEditPlan::Clear => {
                self.per_key_buffers[ki].take();
                self.per_key_visible_buffers[ki].take();
                self.per_key_draw_args_buffers[ki].take();
                self.per_key_bind_groups[ki] = None;
                self.per_key_all_bind_groups[ki] = None;
                self.per_key_counts[ki] = 0;
                self.compact_key[ki] = false;
                self.per_key_draw_args_cpu[ki].clear();
                self.frame_chunk_counts[ki] = 0;
                self.bucket_indexes[ki] = None;
                Some(stats)
            }
            RawEditPlan::Unchanged => Some(stats),
            RawEditPlan::Direct {
                inserted,
                bucket_index,
            } => {
                let buf = self.per_key_buffers[ki].as_ref()?.inner();
                let (b, c) = write_inserted_spans(queue, buf, &inserted);
                stats.note_write_bytes = b;
                stats.note_write_calls = c;
                // 保守：任何实际内容变化后开启该 key 的压紧路径（即使新内容已无重音，
                // 结果仍正确；静态低/高重叠 key 在初次上传后保持关闭）。
                self.compact_key[ki] = true;
                self.bucket_indexes[ki] = bucket_index;
                Some(stats)
            }
            RawEditPlan::Replace {
                new_count,
                new_size,
                inserted,
                copy_plan,
                bucket_index,
            } => {
                if shared.budget.reserve(new_size).is_err() {
                    return None;
                }
                let new_buf = TrackedBuffer::new(
                    device,
                    &BufferDescriptor {
                        label: Some("all_notes_key"),
                        size: new_size,
                        usage: BufferUsages::STORAGE
                            | BufferUsages::COPY_SRC
                            | BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    },
                );
                let old_buf = self.per_key_buffers[ki].take();

                let chunk_total = new_count.div_ceil(256).max(1);
                if !shared.local_workspace {
                    let vis_size = u64::from(chunk_total) * 256 * 4;
                    let args_size = u64::from(chunk_total) * 40;
                    let need_vis = self.per_key_visible_buffers[ki]
                        .as_ref()
                        .is_none_or(|b| b.size() < vis_size);
                    if need_vis {
                        self.per_key_visible_buffers[ki].take();
                        if shared.budget.reserve(vis_size).is_err() {
                            return None;
                        }
                        self.per_key_visible_buffers[ki] = Some(TrackedBuffer::new(
                            device,
                            &BufferDescriptor {
                                label: Some("visible_indices_key"),
                                size: vis_size,
                                usage: BufferUsages::STORAGE
                                    | BufferUsages::VERTEX
                                    | BufferUsages::COPY_SRC
                                    | BufferUsages::COPY_DST,
                                mapped_at_creation: false,
                            },
                        ));
                    }
                    let need_args = self.per_key_draw_args_buffers[ki]
                        .as_ref()
                        .is_none_or(|b| b.size() < args_size);
                    if need_args {
                        self.per_key_draw_args_buffers[ki].take();
                        if shared.budget.reserve(args_size).is_err() {
                            return None;
                        }
                        self.per_key_draw_args_buffers[ki] = Some(TrackedBuffer::new(
                            device,
                            &BufferDescriptor {
                                label: Some("draw_args_key"),
                                size: args_size,
                                usage: if shared.use_indirect {
                                    BufferUsages::STORAGE
                                        | BufferUsages::INDIRECT
                                        | BufferUsages::COPY_SRC
                                        | BufferUsages::COPY_DST
                                } else {
                                    BufferUsages::STORAGE
                                        | BufferUsages::COPY_SRC
                                        | BufferUsages::COPY_DST
                                },
                                mapped_at_creation: false,
                            },
                        ));
                    }
                }
                self.per_key_buffers[ki] = Some(new_buf);
                let (cull_bg, all_bg) = if shared.local_workspace {
                    let all_buf = self.per_key_buffers[ki].as_ref().expect("just set");
                    (None, Some(shared.create_all_bind_group(all_buf)))
                } else {
                    let all_buf = self.per_key_buffers[ki].as_ref().expect("just set");
                    let vis_buf = self.per_key_visible_buffers[ki]
                        .as_ref()
                        .expect("visible buffer ensured");
                    let args_buf = self.per_key_draw_args_buffers[ki]
                        .as_ref()
                        .expect("args buffer ensured");
                    (
                        Some(shared.create_full_cull_bind_group(key, all_buf, vis_buf, args_buf)),
                        Some(shared.create_all_bind_group(all_buf)),
                    )
                };
                self.per_key_bind_groups[ki] = cull_bg;
                self.per_key_all_bind_groups[ki] = all_bg;

                let new_buf_ref = self.per_key_buffers[ki].as_ref().expect("just set").inner();
                let (wb, wc) = write_inserted_spans(queue, new_buf_ref, &inserted);
                stats.note_write_bytes = wb;
                stats.note_write_calls = wc;

                let mut enc = device.create_command_encoder(&Default::default());
                if let Some(old) = old_buf.as_ref() {
                    for (old_off, new_off, len) in copy_plan {
                        let size = u64::from(len) * inst_size();
                        enc.copy_buffer_to_buffer(
                            old.inner(),
                            u64::from(old_off) * inst_size(),
                            new_buf_ref,
                            u64::from(new_off) * inst_size(),
                            size,
                        );
                        stats.note_copy_bytes += size;
                        stats.note_copy_calls += 1;
                    }
                    queue.submit([enc.finish()]);
                } else {
                    drop(enc);
                    if !copy_plan.is_empty() {
                        return None;
                    }
                }
                drop(old_buf);
                self.per_key_counts[ki] = new_count;
                self.compact_key[ki] = true;
                self.per_key_draw_args_cpu[ki].clear();
                self.frame_chunk_counts[ki] = 0;
                self.bucket_indexes[ki] = bucket_index;
                Some(stats)
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn test_args_cpu(&self, key: u8) -> &[(u32, u32)] {
        &self.per_key_draw_args_cpu[key as usize]
    }
}
