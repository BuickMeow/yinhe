//! 单音符/批量编辑的 GPU 增量上传：原始实例分段替换 + 全部保留档摘要段级更新。
//!
//! 输入是相对上次上传的净变化（每 key：旧版本/被删/移出的音符 + 新版本/
//! 新增/移入的音符）。原始层按 GPU 排序全序计算旧/新下标：下标不变时只写
//! 变化项；发生重排或数量变化时分配新 buffer，经 GPU 拷贝保留未变段并写入
//! 新段，避免 CPU 重传整键。摘要层按块聚合并合并脏块范围，只替换受影响摘要
//! 段；所有保留档都从当前音符源重算脏块，不从下级赢家推导上级票数。

mod plan;

use std::collections::HashSet;

use wgpu::*;
use yinhe_types::{Note, NoteSource};

use super::CullState;
use crate::cull::summary::{CullShared, PatchError};
use crate::resource::TrackedBuffer;
use crate::vertex::NoteInstance;

use plan::{RawEditPlan, RawPlanError, inst_size, plan_raw_key_edit, plan_summary_key_edit};

/// 单个 key 相对 GPU 当前内容的净变化音符。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IncrementalKeyEdit {
    pub key: u8,
    /// 旧状态中存在、新状态中已不在该 key（或被修改前的旧版本）的音符。
    pub old_notes: Vec<Note>,
    /// 新状态中存在于该 key、旧状态中不存在（或被修改后的新版本）的音符。
    pub new_notes: Vec<Note>,
}

/// 增量上传实际写入/GPU 拷贝统计（对应 queue.write_buffer 与
/// copy_buffer_to_buffer；不含驱动内部 staging）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuEditStats {
    pub note_write_bytes: u64,
    pub note_write_calls: u32,
    pub note_copy_bytes: u64,
    pub note_copy_calls: u32,
    pub summary_write_bytes: u64,
    pub summary_write_calls: u32,
    pub summary_copy_bytes: u64,
    pub summary_copy_calls: u32,
}

impl GpuEditStats {
    fn add_assign(&mut self, other: GpuEditStats) {
        self.note_write_bytes += other.note_write_bytes;
        self.note_write_calls += other.note_write_calls;
        self.note_copy_bytes += other.note_copy_bytes;
        self.note_copy_calls += other.note_copy_calls;
        self.summary_write_bytes += other.summary_write_bytes;
        self.summary_write_calls += other.summary_write_calls;
        self.summary_copy_bytes += other.summary_copy_bytes;
        self.summary_copy_calls += other.summary_copy_calls;
    }
}

/// 写插入项到新/现有 buffer：连续下标合并为一次 queue.write_buffer。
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

impl CullState {
    /// 应用一批按 key 合并的净音符变化：增量更新原始层 + 全部摘要档。
    ///
    /// 前置条件：GPU cull 已就绪、hidden_notes 为空、cull 路径不涉及全量重传。
    /// 任一校验/预算失败返回 None，调用方应回退全量上传。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(crate) fn apply_note_edits(
        &mut self,
        device: &Device,
        queue: &Queue,
        uniform_buffer: &Buffer,
        midi_src: &dyn NoteSource,
        track_visible: &[bool],
        edits: &[IncrementalKeyEdit],
    ) -> Option<GpuEditStats> {
        let mut total = GpuEditStats::default();
        for edit in edits {
            let key = edit.key;
            let ki = key as usize;
            let bucket = midi_src.key_notes(key);
            let current_count = bucket.len() as u32;
            let old_count = self.per_key_counts[ki];
            let expected_new =
                old_count as i64 - edit.old_notes.len() as i64 + edit.new_notes.len() as i64;
            if expected_new < 0 || expected_new as u32 != current_count {
                tracing::error!(
                    "[cull-edit] key {key} 净变化计数不一致: old={old_count} -{} +{} != model {current_count}",
                    edit.old_notes.len(),
                    edit.new_notes.len()
                );
                return None;
            }
            let plan = match plan_raw_key_edit(
                key,
                bucket,
                old_count,
                current_count,
                &edit.old_notes,
                &edit.new_notes,
                self.per_key_buffers[ki].is_some(),
            ) {
                Ok(plan) => plan,
                Err(RawPlanError::OutOfBounds) => {
                    tracing::error!("[cull-edit] key {key} 原始下标计划越界");
                    return None;
                }
                Err(RawPlanError::CopyPlanStalled) => {
                    tracing::error!("[cull-edit] key {key} 拷贝计划停滞");
                    return None;
                }
            };
            let raw = self.apply_raw_key_edit(device, queue, uniform_buffer, key, plan)?;
            total.add_assign(raw);

            let summary = self.apply_summary_key_edit(
                device,
                queue,
                uniform_buffer,
                midi_src,
                track_visible,
                key,
                &edit.old_notes,
                &edit.new_notes,
            )?;
            total.add_assign(summary);
        }
        self.notes_dirty = true;
        Some(total)
    }

    fn apply_raw_key_edit(
        &mut self,
        device: &Device,
        queue: &Queue,
        uniform_buffer: &Buffer,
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
                self.notes_dirty = true;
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
                // 情况 2：重排或数量变化 → 新 buffer + GPU 拷贝未变段 + 写新段。
                if self.budget.reserve(new_size).is_err() {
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
                if self.local_workspace {
                    self.per_key_buffers[ki] = Some(new_buf);
                    let all_buf = self.per_key_buffers[ki].as_ref().expect("just set");
                    self.per_key_all_bind_groups[ki] =
                        Some(device.create_bind_group(&BindGroupDescriptor {
                            label: Some("all_instances_bind_group"),
                            layout: &self.all_bind_group_layout,
                            entries: &[BindGroupEntry {
                                binding: 0,
                                resource: all_buf.as_entire_binding(),
                            }],
                        }));
                } else {
                    let vis_size = u64::from(chunk_total) * 256 * 4;
                    let args_size = u64::from(chunk_total) * 40;
                    let need_vis = self.per_key_visible_buffers[ki]
                        .as_ref()
                        .is_none_or(|b| b.size() < vis_size);
                    if need_vis {
                        self.per_key_visible_buffers[ki].take();
                        if self.budget.reserve(vis_size).is_err() {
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
                        if self.budget.reserve(args_size).is_err() {
                            return None;
                        }
                        self.per_key_draw_args_buffers[ki] = Some(TrackedBuffer::new(
                            device,
                            &BufferDescriptor {
                                label: Some("draw_args_key"),
                                size: args_size,
                                usage: if self.use_indirect {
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
                    self.per_key_buffers[ki] = Some(new_buf);
                    self.recreate_cull_bind_group(device, uniform_buffer, key);
                }

                let new_buf_ref = self.per_key_buffers[ki].as_ref().expect("just set").inner();
                // 写插入项（新 buffer 与拷贝目标不重叠，提交顺序无关）。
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
                    // 原为空 key：只有插入项，无拷贝目标；若计划仍要求拷贝说明异常。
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

    #[allow(clippy::too_many_arguments)]
    fn apply_summary_key_edit(
        &mut self,
        device: &Device,
        queue: &Queue,
        uniform_buffer: &Buffer,
        midi_src: &dyn NoteSource,
        track_visible: &[bool],
        key: u8,
        old_notes: &[Note],
        new_notes: &[Note],
    ) -> Option<GpuEditStats> {
        let mut total = GpuEditStats::default();
        let ki = key as usize;
        let levels = self.summary_levels.len();
        let new_ids: HashSet<u32> = new_notes.iter().map(|n| n.id).collect();
        for level_idx in 0..levels {
            let Some(level) = self.summary_levels.get(level_idx) else {
                break;
            };
            if !level.is_ready() {
                // 该档未启用/未维护（例如 LOD 关闭时）：跳过摘要增量。
                continue;
            }
            let plan = plan_summary_key_edit(
                midi_src,
                track_visible,
                key,
                old_notes,
                new_notes,
                &new_ids,
                level.block_ticks,
                level.per_key_counts[ki],
                &level.block_presence[ki],
            )?;
            if plan.patches.is_empty() {
                continue;
            }
            let shared = CullShared {
                uniform_buffer,
                cull_layout: &self.bind_group_layout,
                all_layout: &self.all_bind_group_layout,
                track_mask: &self.track_mask_buffer,
                track_selected: &self.track_selected_buffer,
                dispatch_args: &self.dispatch_args_buffer,
            };
            let Some(level) = self.summary_levels.get_mut(level_idx) else {
                break;
            };
            match level.apply_key_patches(
                device,
                queue,
                &shared,
                &self.budget,
                key,
                plan.new_total,
                &plan.patches,
            ) {
                Ok(s) => {
                    level.block_presence[ki] = plan.new_presence;
                    total.summary_write_bytes += s.write_bytes;
                    total.summary_write_calls += s.write_calls;
                    total.summary_copy_bytes += s.copy_bytes;
                    total.summary_copy_calls += s.copy_calls;
                }
                Err(PatchError::Budget(e)) => {
                    tracing::error!("[cull-edit] 摘要增量上传失败：{e}");
                    return None;
                }
                Err(PatchError::MissingBuffer) => return None,
            }
        }
        Some(total)
    }
}

#[cfg(test)]
mod tests;
