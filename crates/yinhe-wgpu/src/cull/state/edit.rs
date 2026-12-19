//! 单音符/批量编辑的 GPU 增量上传：原始实例分段替换 + 全部保留档摘要段级更新。
//!
//! 输入是相对上次上传的净变化（每 key：旧版本/被删/移出的音符 + 新版本/
//! 新增/移入的音符）。原始层按 GPU 排序全序计算旧/新下标：下标不变时只写
//! 变化项；发生重排或数量变化时分配新 buffer，经 GPU 拷贝保留未变段并写入
//! 新段，避免 CPU 重传整键。摘要层按块聚合并合并脏块范围，只替换受影响摘要
//! 段；所有保留档都从当前音符源重算脏块，不从下级赢家推导上级票数。

use std::cmp::Ordering;
use std::collections::HashSet;

use wgpu::*;
use yinhe_types::{Note, NoteBucket, NoteSource};

use super::CullState;
use crate::cull::bucket::{BLOCK_CHUNKS, KeyBucketIndex};
use crate::cull::summary::{CullShared, KeySummaryPatch, PatchError};
use crate::pianoroll::summary::build_key_summary_blocks_with;
use crate::resource::TrackedBuffer;
use crate::vertex::NoteInstance;

/// 单个 key 相对 GPU 当前内容的净变化音符。
#[derive(Clone, Debug, Default)]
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

#[inline]
fn inst_from_note(note: &Note, key: u8) -> NoteInstance {
    NoteInstance {
        start_tick: note.start_tick,
        end_tick: note.end_tick,
        packed: NoteInstance::pack(key, note.track, note.velocity),
    }
}

/// GPU 原始实例的全序：起点升序、终点降序、力度升序、轨道升序。
#[inline]
fn inst_cmp(a: &NoteInstance, b: &NoteInstance) -> Ordering {
    a.start_tick
        .cmp(&b.start_tick)
        .then_with(|| b.end_tick.cmp(&a.end_tick))
        .then_with(|| a.velocity().cmp(&b.velocity()))
        .then_with(|| a.track().cmp(&b.track()))
}

#[inline]
fn inst_less(a: &NoteInstance, b: &NoteInstance) -> bool {
    inst_cmp(a, b) == Ordering::Less
}

fn inst_eq(a: &NoteInstance, b: &NoteInstance) -> bool {
    a.start_tick == b.start_tick
        && a.end_tick == b.end_tick
        && a.velocity() == b.velocity()
        && a.track() == b.track()
}

#[inline]
fn inst_size() -> u64 {
    std::mem::size_of::<NoteInstance>() as u64
}

/// 从当前模型桶保守重建原始 key 的 tick 桶索引。
///
/// 原始 GPU 实例按起点主序排列，与模型桶的起点分布一致；同起点内重排
/// 只影响同一 65536 块（及共享同起点的相邻块）内的元素归属。因此每个
/// 256-note GPU chunk 用模型块起点作下界、用相邻同起点块组的 max_end 作
/// 上界，保证可见 chunk 范围不漏。复杂度 O(块数 + chunk 数)。
fn conservative_raw_index(bucket: &NoteBucket) -> Option<KeyBucketIndex> {
    let metas = bucket.chunk_metas();
    let total: usize = metas.iter().map(|m| m.len).sum();
    if total == 0 || metas.is_empty() {
        return None;
    }
    // 相邻模型块共享边界起点时视为同一组（同起点音符可跨块重排）。
    let mut group_of = vec![0usize; metas.len()];
    let mut groups = 0usize;
    for j in 0..metas.len() {
        if j > 0 && metas[j - 1].last_start == metas[j].first_start {
            group_of[j] = groups - 1;
        } else {
            group_of[j] = groups;
            groups += 1;
        }
    }
    let mut group_max_end = vec![0u32; groups];
    for (j, m) in metas.iter().enumerate() {
        let g = group_of[j];
        group_max_end[g] = group_max_end[g].max(m.max_end);
    }
    let chunk_total = total.div_ceil(256);
    let mut chunk_start = vec![0u32; chunk_total];
    let mut chunk_max_end = vec![0u32; chunk_total];
    let mut mi = 0usize;
    let mut meta_start = 0usize;
    for (c, (cs, ce)) in chunk_start
        .iter_mut()
        .zip(chunk_max_end.iter_mut())
        .enumerate()
    {
        let range_start = c * 256;
        let range_end = (range_start + 256).min(total);
        while mi + 1 < metas.len() && meta_start + metas[mi].len <= range_start {
            meta_start += metas[mi].len;
            mi += 1;
        }
        let mut j = mi;
        let mut off = meta_start;
        let mut min_start = u32::MAX;
        let mut max_end = 0u32;
        while j < metas.len() && off < range_end {
            min_start = min_start.min(metas[j].first_start);
            max_end = max_end.max(group_max_end[group_of[j]]);
            off += metas[j].len;
            j += 1;
        }
        if min_start == u32::MAX {
            min_start = 0;
        }
        *cs = min_start;
        *ce = max_end;
    }
    for c in 1..chunk_total {
        debug_assert!(chunk_start[c - 1] <= chunk_start[c]);
    }
    let n_blocks = chunk_max_end.len().div_ceil(BLOCK_CHUNKS);
    let mut per_block_max = vec![0u32; n_blocks];
    for (ci, &m) in chunk_max_end.iter().enumerate() {
        per_block_max[ci / BLOCK_CHUNKS] = per_block_max[ci / BLOCK_CHUNKS].max(m);
    }
    let mut block_prefix_max = Vec::new();
    let mut cur = 0u32;
    for (bi, &m) in per_block_max.iter().enumerate() {
        cur = cur.max(m);
        if bi % BLOCK_CHUNKS == BLOCK_CHUNKS - 1 || bi == n_blocks - 1 {
            block_prefix_max.push(cur);
        }
    }
    let mut block_suffix_max = Vec::with_capacity(n_blocks);
    let mut cur = 0u32;
    for &m in per_block_max.iter().rev() {
        cur = cur.max(m);
        block_suffix_max.push(cur);
    }
    block_suffix_max.reverse();
    Some(KeyBucketIndex {
        full: false,
        chunk_start,
        chunk_max_end,
        block_prefix_max,
        block_suffix_max,
        chunk_total: chunk_total as u32,
    })
}

/// 计算被删/旧实例在旧数组中的下标，以及新增/新实例在新数组中的下标。
/// 返回 `(removed, inserted)`，均按“比较器顺序”排序（非下标序）。
type InstanceRanks = (Vec<(u32, NoteInstance)>, Vec<(u32, NoteInstance)>);

fn rank_key_changes(
    bucket: &NoteBucket,
    key: u8,
    old_insts: &mut [NoteInstance],
    new_insts: &mut [NoteInstance],
) -> InstanceRanks {
    old_insts.sort_by(inst_cmp);
    new_insts.sort_by(inst_cmp);
    // 抵消两边完全相同的实例（例如仅 id 改名/复合 delta 中未变项），
    // 对原始层字节无影响。
    let mut old_c = Vec::with_capacity(old_insts.len());
    let mut new_c = Vec::with_capacity(new_insts.len());
    let (mut oi, mut ni) = (0usize, 0usize);
    while oi < old_insts.len() && ni < new_insts.len() {
        match inst_cmp(&old_insts[oi], &new_insts[ni]) {
            Ordering::Less => {
                old_c.push(old_insts[oi]);
                oi += 1;
            }
            Ordering::Greater => {
                new_c.push(new_insts[ni]);
                ni += 1;
            }
            Ordering::Equal => {
                oi += 1;
                ni += 1;
            }
        }
    }
    old_c.extend_from_slice(&old_insts[oi..]);
    new_c.extend_from_slice(&new_insts[ni..]);
    if old_c.is_empty() && new_c.is_empty() {
        return (Vec::new(), Vec::new());
    }

    // 按起点分组（列表已按起点/全序升序）。
    let mut starts: Vec<u32> = Vec::new();
    for x in old_c.iter().chain(new_c.iter()) {
        starts.push(x.start_tick);
    }
    starts.sort_unstable();
    starts.dedup();

    let mut removed = Vec::with_capacity(old_c.len());
    let mut inserted = Vec::with_capacity(new_c.len());
    let old_before = |tick: u32| old_c.partition_point(|x| x.start_tick < tick) as u32;
    let new_before = |tick: u32| new_c.partition_point(|x| x.start_tick < tick) as u32;
    for s in starts {
        let oa = old_c.partition_point(|x| x.start_tick < s);
        let ob = old_c.partition_point(|x| x.start_tick <= s);
        let na = new_c.partition_point(|x| x.start_tick < s);
        let nb = new_c.partition_point(|x| x.start_tick <= s);
        let old_at = &old_c[oa..ob];
        let new_at = &new_c[na..nb];

        // 合并旧/新目标元组并去重（升序）。
        let mut targets: Vec<NoteInstance> = Vec::with_capacity(old_at.len() + new_at.len());
        targets.extend_from_slice(old_at);
        targets.extend_from_slice(new_at);
        targets.sort_by(inst_cmp);
        targets.dedup_by(|a, b| inst_eq(a, b));

        // 当前模型中起点为 s 的完整 run：O(run * log U)。
        let mut diff = vec![0u32; targets.len() + 1];
        let mut run_count = 0u64;
        bucket.for_each_starting_at(s, |note| {
            run_count += 1;
            let inst = inst_from_note(note, key);
            let j = targets.partition_point(|t| !inst_less(&inst, t));
            if j < targets.len() {
                diff[j] += 1;
            }
        });
        let mut counts_run = vec![0u32; targets.len()];
        let mut acc = 0u32;
        for (i, &d) in diff.iter().enumerate().take(targets.len()) {
            acc += d;
            counts_run[i] = acc;
        }

        let before_current = bucket.count_before_tick(s) as i64;
        let before_old_state = before_current - new_before(s) as i64 + old_before(s) as i64;
        debug_assert!(before_old_state >= 0);
        debug_assert!(counts_run.iter().all(|&c| (c as u64) <= run_count));

        // 同一相等实例的多次出现依次占用相邻下标。
        let mut old_seen: Vec<(NoteInstance, u32)> = Vec::new();
        for inst in old_at {
            let idx = targets
                .binary_search_by(|t| inst_cmp(t, inst))
                .expect("target exists");
            let less_run = counts_run[idx] as i64;
            let less_new = new_at.partition_point(|x| inst_less(x, inst)) as i64;
            let less_old = old_at.partition_point(|x| inst_less(x, inst)) as i64;
            let base = before_old_state + less_run - less_new + less_old;
            debug_assert!(base >= 0);
            let occ = old_seen
                .iter()
                .find(|(x, _)| inst_eq(x, inst))
                .map(|(_, n)| *n)
                .unwrap_or(0);
            removed.push((base as u32 + occ, *inst));
            if let Some(entry) = old_seen.iter_mut().find(|(x, _)| inst_eq(x, inst)) {
                entry.1 += 1;
            } else {
                old_seen.push((*inst, 1));
            }
        }
        let mut new_seen: Vec<(NoteInstance, u32)> = Vec::new();
        for inst in new_at {
            let idx = targets
                .binary_search_by(|t| inst_cmp(t, inst))
                .expect("target exists");
            let less_run = counts_run[idx] as i64;
            let base = before_current + less_run;
            let occ = new_seen
                .iter()
                .find(|(x, _)| inst_eq(x, inst))
                .map(|(_, n)| *n)
                .unwrap_or(0);
            inserted.push((base as u32 + occ, *inst));
            if let Some(entry) = new_seen.iter_mut().find(|(x, _)| inst_eq(x, inst)) {
                entry.1 += 1;
            } else {
                new_seen.push((*inst, 1));
            }
        }
    }
    removed.sort_by_key(|(rank, _)| *rank);
    inserted.sort_by_key(|(rank, _)| *rank);
    debug_assert!(removed.windows(2).all(|w| w[0].0 < w[1].0));
    debug_assert!(inserted.windows(2).all(|w| w[0].0 < w[1].0));
    (removed, inserted)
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
            let raw = self.apply_raw_key_edit(
                device,
                queue,
                uniform_buffer,
                key,
                bucket,
                old_count,
                current_count,
                &edit.old_notes,
                &edit.new_notes,
            )?;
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

    #[allow(clippy::too_many_arguments)]
    fn apply_raw_key_edit(
        &mut self,
        device: &Device,
        queue: &Queue,
        uniform_buffer: &Buffer,
        key: u8,
        bucket: &NoteBucket,
        old_count: u32,
        new_count: u32,
        old_notes: &[Note],
        new_notes: &[Note],
    ) -> Option<GpuEditStats> {
        let ki = key as usize;
        let mut stats = GpuEditStats::default();
        if new_count == 0 {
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
            return Some(stats);
        }

        let mut old_insts: Vec<NoteInstance> =
            old_notes.iter().map(|n| inst_from_note(n, key)).collect();
        let mut new_insts: Vec<NoteInstance> =
            new_notes.iter().map(|n| inst_from_note(n, key)).collect();
        let (removed, inserted) = rank_key_changes(bucket, key, &mut old_insts, &mut new_insts);
        if (removed.len() as u32) > old_count
            || (new_count as i64) != old_count as i64 - removed.len() as i64 + inserted.len() as i64
        {
            tracing::error!("[cull-edit] key {key} 原始下标计划越界");
            return None;
        }
        if removed.is_empty() && inserted.is_empty() {
            return Some(stats);
        }

        // 情况 1：数量不变、变化项下标一一对应 → 直接按 12B 写入，不搬移。
        let direct = old_count == new_count
            && removed.len() == inserted.len()
            && removed.iter().zip(inserted.iter()).all(|(r, i)| r.0 == i.0);
        if direct && self.per_key_buffers[ki].is_some() {
            let buf = self.per_key_buffers[ki].as_ref().expect("checked").inner();
            let (b, c) = write_inserted_spans(queue, buf, &inserted);
            stats.note_write_bytes = b;
            stats.note_write_calls = c;
            // 保守：任何实际内容变化后开启该 key 的压紧路径（即使新内容已无重音，
            // 结果仍正确；静态低/高重叠 key 在初次上传后保持关闭）。
            self.compact_key[ki] = true;
            self.bucket_indexes[ki] = conservative_raw_index(bucket);
            return Some(stats);
        }

        // 情况 2：重排或数量变化 → 新 buffer + GPU 拷贝未变段 + 写新段。
        let new_size = (new_count as u64 * inst_size()).max(4096);
        if self.budget.reserve(new_size).is_err() {
            return None;
        }
        let new_buf = TrackedBuffer::new(
            device,
            &BufferDescriptor {
                label: Some("all_notes_key"),
                size: new_size,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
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
                            BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST
                        },
                        mapped_at_creation: false,
                    },
                ));
            }
            self.per_key_buffers[ki] = Some(new_buf);
            self.recreate_cull_bind_group(device, uniform_buffer, key);
        }

        let new_buf_ref = self.per_key_buffers[ki].as_ref().expect("just set").inner();
        // 生成旧→新映射：插入项直接写入新 buffer，连续未变段从旧 buffer 拷贝。
        let mut copy_plan: Vec<(u32, u32, u32)> = Vec::new();
        let mut ri = 0usize;
        let mut oi = 0u32;
        let mut new_pos = 0u32;
        let mut ii = 0usize;
        while new_pos < new_count {
            if ii < inserted.len() && inserted[ii].0 == new_pos {
                new_pos += 1;
                ii += 1;
                continue;
            }
            while ri < removed.len() && removed[ri].0 == oi {
                oi += 1;
                ri += 1;
            }
            let next_removed = removed.get(ri).map(|r| r.0).unwrap_or(old_count);
            let next_insert = inserted.get(ii).map(|i| i.0).unwrap_or(new_count);
            let by_old = next_removed.saturating_sub(oi);
            let by_new = next_insert.saturating_sub(new_pos);
            let len = by_old.min(by_new).min(old_count.saturating_sub(oi));
            if len == 0 {
                tracing::error!("[cull-edit] key {key} 拷贝计划停滞");
                return None;
            }
            copy_plan.push((oi, new_pos, len));
            oi += len;
            new_pos += len;
        }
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
            // 原为空 key：只有插入项，无拷贝目标；若插入项未被连续覆盖说明计划异常。
            if !removed.is_empty() {
                return None;
            }
        }
        drop(old_buf);
        self.per_key_counts[ki] = new_count;
        self.compact_key[ki] = true;
        self.per_key_draw_args_cpu[ki].clear();
        self.frame_chunk_counts[ki] = 0;
        self.bucket_indexes[ki] = conservative_raw_index(bucket);
        Some(stats)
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
        let shared_uniform = uniform_buffer;
        let new_ids: HashSet<u32> = new_notes.iter().map(|n| n.id).collect();
        for level_idx in 0..levels {
            let Some(level) = self.summary_levels.get(level_idx) else {
                break;
            };
            if !level.is_ready() {
                // 该档未启用/未维护（例如 LOD 关闭时）：跳过摘要增量。
                continue;
            }
            let block_ticks = level.block_ticks;
            let block = u64::from(block_ticks.max(1));
            let visible = |n: &Note| track_visible.get(n.track as usize).copied().unwrap_or(true);
            let mut dirty: Vec<u32> = Vec::new();
            for n in old_notes {
                if visible(n) {
                    dirty.push((u64::from(n.start_tick) / block) as u32);
                }
            }
            for n in new_notes {
                if visible(n) {
                    dirty.push((u64::from(n.start_tick) / block) as u32);
                }
            }
            if dirty.is_empty() {
                continue;
            }
            dirty.sort_unstable();
            dirty.dedup();
            // 合并相邻脏块成区间。
            let mut ranges: Vec<(u32, u32)> = Vec::new();
            for b in dirty {
                match ranges.last_mut() {
                    Some((_, hi)) if b <= hi.saturating_add(1) => *hi = (*hi).max(b),
                    _ => ranges.push((b, b)),
                }
            }

            let mut presence = level.block_presence[ki].clone();
            let old_total = level.per_key_counts[ki];
            let mut patches: Vec<KeySummaryPatch> = Vec::new();
            let mut new_total_i = old_total as i64;
            let mut new_presence = presence.clone();
            for (lo, hi) in ranges {
                let old_index = presence.count_before(lo) as u32;
                let old_len = presence.count_range(lo, hi) as u32;
                let old_segs = build_key_summary_blocks_with(
                    midi_src,
                    key,
                    lo,
                    hi,
                    block_ticks,
                    track_visible,
                    Some(&new_ids),
                    old_notes,
                );
                let new_segs = build_key_summary_blocks_with(
                    midi_src,
                    key,
                    lo,
                    hi,
                    block_ticks,
                    track_visible,
                    None,
                    &[],
                );
                debug_assert_eq!(
                    old_segs.len() as u32,
                    old_len,
                    "旧摘要 presence 与重聚合段数不一致"
                );
                if old_segs == new_segs {
                    continue;
                }
                new_presence.clear_range(lo, hi);
                for seg in &new_segs {
                    new_presence.set((u64::from(seg.start_tick()) / block) as u32);
                }
                new_total_i += new_segs.len() as i64 - old_len as i64;
                patches.push(KeySummaryPatch {
                    old_index,
                    old_len,
                    new_segments: new_segs,
                });
            }
            if patches.is_empty() {
                continue;
            }
            if new_total_i < 0 {
                return None;
            }
            let new_total = new_total_i as u32;
            // 占位保证 presence 变量在旧索引计算后不再被读取。
            let _ = &mut presence;
            let shared = CullShared {
                uniform_buffer: shared_uniform,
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
                new_total,
                &patches,
            ) {
                Ok(s) => {
                    level.block_presence[ki] = new_presence;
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
mod tests {
    use super::*;
    use crate::GpuCaps;
    use crate::cull::tests::headless_device;
    use crate::pianoroll::{SUMMARY_BLOCK_TICKS, build_key_notes, build_key_summary_from_source};
    use std::collections::HashSet;
    use yinhe_test_helpers::{MockMidi, make_midi};
    use yinhe_types::{Note, NoteBucket, NoteSource};

    fn read_buf(device: &Device, queue: &Queue, buf: &Buffer, size: u64) -> Vec<u8> {
        if size == 0 {
            return Vec::new();
        }
        let readback = device.create_buffer(&BufferDescriptor {
            label: Some("edit_readback"),
            size,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_buffer_to_buffer(buf, 0, &readback, 0, size);
        queue.submit([enc.finish()]);
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done2 = done.clone();
        readback.slice(..).map_async(MapMode::Read, move |_| {
            done2.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        assert!(done.load(std::sync::atomic::Ordering::SeqCst));
        let view = readback.slice(..).get_mapped_range().expect("map");
        let out = view.to_vec();
        drop(view);
        readback.unmap();
        out
    }

    fn new_cull(device: &Device, local: bool) -> CullState {
        CullState::new_with_caps_summary_blocks_workspace(
            device,
            GpuCaps::default(),
            &SUMMARY_BLOCK_TICKS,
            local,
        )
    }

    fn full_upload(
        cull: &mut CullState,
        device: &Device,
        queue: &Queue,
        uniform_buf: &Buffer,
        model: &dyn NoteSource,
        tv: &[bool],
    ) {
        let hidden = HashSet::new();
        for key in 0u8..=u8::MAX {
            let notes = build_key_notes(model, key, &hidden, &[]);
            cull.upload_one_key(device, queue, uniform_buf, key, &notes)
                .expect("upload key");
        }
        for (level, &block) in SUMMARY_BLOCK_TICKS.iter().enumerate() {
            for key in 0u8..=u8::MAX {
                let notes = build_key_summary_from_source(model, key, block, tv, &hidden);
                let ok =
                    cull.upload_summary_key_initial(device, queue, uniform_buf, level, key, &notes);
                assert!(ok, "upload summary level {level} key {key}");
            }
        }
    }

    type Snapshot = (Vec<(u8, Vec<u8>)>, Vec<(usize, u8, Vec<u8>)>);

    fn snapshot(cull: &CullState, device: &Device, queue: &Queue) -> Snapshot {
        let mut raws = Vec::new();
        for key in 58u8..=64 {
            let bytes = match &cull.per_key_buffers[key as usize] {
                Some(b) => {
                    let n = cull.per_key_counts[key as usize] as u64 * inst_size();
                    read_buf(device, queue, b.inner(), n)
                }
                None => Vec::new(),
            };
            raws.push((key, bytes));
        }
        let mut sums = Vec::new();
        for (level, lvl) in cull.summary_levels.iter().enumerate() {
            for key in 58u8..=64 {
                let bytes = match &lvl.per_key_buffers[key as usize] {
                    Some(b) => {
                        let n = lvl.per_key_counts[key as usize] as u64 * inst_size();
                        read_buf(device, queue, b.inner(), n)
                    }
                    None => Vec::new(),
                };
                sums.push((level, key, bytes));
            }
        }
        (raws, sums)
    }

    fn notes_of(model: &MockMidi, key: u8) -> Vec<Note> {
        model.notes[key as usize].iter().copied().collect()
    }

    fn set_notes(model: &mut MockMidi, key: u8, mut notes: Vec<Note>) {
        notes.sort_by_key(|n| n.start_tick);
        model.notes[key as usize] = NoteBucket::from_sorted(notes);
    }

    /// 同几何重音标记：仅当原始 key 内存在相邻同起点同终点实例时开启；
    /// 首次上传无重音的 key 关闭（跳过压紧 prepass），插入重复后才保守开启。
    /// 评估用：测量 D 局部工作区每帧 128 key 创建 compute BindGroup 的 CPU 成本。
    #[test]
    #[ignore]
    fn workspace_bind_group_bench() {
        let Some((device, _queue)) = headless_device() else {
            return;
        };
        let mut cull = CullState::new_with_caps_summary_blocks_workspace(
            &device,
            GpuCaps::default(),
            &SUMMARY_BLOCK_TICKS,
            true,
        );
        let uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("bind_bench_uniform"),
            size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let all_buf = TrackedBuffer::new(
            &device,
            &BufferDescriptor {
                label: Some("bind_bench_all"),
                size: 4096,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        );
        let mut chunks = [0u32; yinhe_types::KEY_COUNT];
        for c in chunks.iter_mut().take(128) {
            *c = 8;
        }
        let (_, layouts) = cull
            .layout_workspace(0, 127, &chunks, false)
            .expect("layout");
        let t = std::time::Instant::now();
        let mut made = 0u64;
        for _ in 0..50 {
            for (key, layout) in layouts.iter().enumerate().take(128) {
                let _bg = cull.create_workspace_bind_group(
                    key as u8,
                    &all_buf,
                    layout.expect("layout"),
                    &uniform_buf,
                );
                made += 1;
            }
        }
        let elapsed = t.elapsed();
        println!(
            "[bindgroup bench] {made} groups in {:.2}ms => {:.2}us/group, {:.3}ms per 128-key frame",
            elapsed.as_secs_f64() * 1e3,
            elapsed.as_secs_f64() * 1e6 / made as f64,
            elapsed.as_secs_f64() * 1e3 / 50.0
        );
    }

    #[test]
    fn compact_key_flag_tracks_duplicate_geometry() {
        let Some((device, queue)) = headless_device() else {
            return;
        };
        let uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("compact_flag_uniform"),
            size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut cull = CullState::new_with_caps_summary_blocks_workspace(
            &device,
            GpuCaps::default(),
            &SUMMARY_BLOCK_TICKS,
            true,
        );
        let inst = |start: u32, end: u32, vel: u8| NoteInstance {
            start_tick: start,
            end_tick: end,
            packed: NoteInstance::pack(60, 0, vel),
        };
        let distinct = vec![inst(0, 10, 80), inst(0, 20, 90), inst(30, 40, 70)];
        cull.upload_one_key(&device, &queue, &uniform_buf, 60, &distinct)
            .expect("upload distinct");
        assert!(!cull.compact_key[60], "无完全同几何重音时不启用压紧");

        let dup = vec![
            inst(0, 20, 80),
            inst(0, 20, 90),
            inst(0, 40, 70),
            inst(30, 40, 60),
        ];
        cull.upload_one_key(&device, &queue, &uniform_buf, 60, &dup)
            .expect("upload dup");
        assert!(cull.compact_key[60], "相邻同起点同终点重音应开启压紧");

        // 摘要层布局不需要压紧 args（40B/chunk），原始层压缩 key 为 60B/chunk。
        let mut chunks = [0u32; yinhe_types::KEY_COUNT];
        chunks[60] = 4;
        let (_, raw_layouts) = cull
            .layout_workspace(60, 60, &chunks, false)
            .expect("raw layout");
        assert_eq!(raw_layouts[60].expect("raw key").args_per_chunk, 60);
        let (_, sum_layouts) = cull
            .layout_workspace(60, 60, &chunks, true)
            .expect("summary layout");
        assert_eq!(sum_layouts[60].expect("sum key").args_per_chunk, 40);
    }

    #[test]
    fn randomized_incremental_edits_match_full_buffers_both_modes() {
        let Some((device, queue)) = headless_device() else {
            return;
        };
        let uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("edit_uniform"),
            size: std::mem::size_of::<crate::vertex::Uniforms>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // 固定伪随机序列：覆盖同起点重复、跨轨、跨块、空 key 重建等。
        let mut seed = 0x1234_5678u32;
        let mut rnd = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 8
        };
        let mut initial = Vec::new();
        for _id in 1..=60u32 {
            let key = 58 + (rnd() % 7) as u8;
            let start = rnd() % 900;
            let len = 1 + rnd() % 5;
            let track = (rnd() % 4) as u16;
            let vel = (rnd() % 127) as u8;
            // 用少量重复几何制造同起点/同终点排序与平票。
            let start = if rnd() % 4 == 0 { 0 } else { start };
            let len = if rnd() % 3 == 0 { 16 } else { len };
            initial.push((key, start, start + len, track, vel));
        }
        let mut model = make_midi(initial);
        for (i, n) in model.notes.iter_mut().enumerate() {
            let _ = (i, n);
        }
        // 让 id 从 1 开始递增（make_midi 已如此）。
        let tv = vec![true, false, true, true];
        let mut next_id = 1000u32;

        for local in [false, true] {
            let mut inc = new_cull(&device, local);
            full_upload(&mut inc, &device, &queue, &uniform_buf, &model, &tv);

            for step in 0..50u32 {
                let mut edits: Vec<IncrementalKeyEdit> = Vec::new();
                match rnd() % 6 {
                    0 => {
                        // 插入
                        let key = 58 + (rnd() % 7) as u8;
                        let start = rnd() % 950;
                        let note = Note {
                            id: next_id,
                            start_tick: start,
                            end_tick: start + 1 + rnd() % 80,
                            velocity: (rnd() % 127) as u8,
                            track: (rnd() % 4) as u16,
                        };
                        next_id += 1;
                        let mut v = notes_of(&model, key);
                        v.push(note);
                        set_notes(&mut model, key, v);
                        edits.push(IncrementalKeyEdit {
                            key,
                            old_notes: vec![],
                            new_notes: vec![note],
                        });
                    }
                    1 => {
                        // 删除随机音符
                        let key = 58 + (rnd() % 7) as u8;
                        let mut v = notes_of(&model, key);
                        if !v.is_empty() {
                            let idx = rnd() as usize % v.len();
                            let gone = v.remove(idx);
                            set_notes(&mut model, key, v);
                            edits.push(IncrementalKeyEdit {
                                key,
                                old_notes: vec![gone],
                                new_notes: vec![],
                            });
                        }
                    }
                    2 => {
                        // 原地改力度/终点/轨
                        let key = 58 + (rnd() % 7) as u8;
                        let mut v = notes_of(&model, key);
                        if !v.is_empty() {
                            let idx = rnd() as usize % v.len();
                            let old = v[idx];
                            let mut new = old;
                            match rnd() % 3 {
                                0 => new.velocity = (rnd() % 127) as u8,
                                1 => new.end_tick = new.start_tick + 1 + rnd() % 200,
                                _ => new.track = (rnd() % 4) as u16,
                            }
                            v[idx] = new;
                            set_notes(&mut model, key, v);
                            edits.push(IncrementalKeyEdit {
                                key,
                                old_notes: vec![old],
                                new_notes: vec![new],
                            });
                        }
                    }
                    3 => {
                        // 同 key 移动起点（可能跨块）
                        let key = 58 + (rnd() % 7) as u8;
                        let mut v = notes_of(&model, key);
                        if !v.is_empty() {
                            let idx = rnd() as usize % v.len();
                            let old = v[idx];
                            let mut new = old;
                            new.start_tick = rnd() % 1000;
                            new.end_tick = new.start_tick + 1 + rnd() % 100;
                            v[idx] = new;
                            set_notes(&mut model, key, v);
                            edits.push(IncrementalKeyEdit {
                                key,
                                old_notes: vec![old],
                                new_notes: vec![new],
                            });
                        }
                    }
                    4 => {
                        // 跨 key 移动
                        let from = 58 + (rnd() % 7) as u8;
                        let to = 58 + (rnd() % 7) as u8;
                        let mut v = notes_of(&model, from);
                        if !v.is_empty() {
                            let idx = rnd() as usize % v.len();
                            let old = v.remove(idx);
                            let mut new = old;
                            new.start_tick = rnd() % 1000;
                            new.end_tick = new.start_tick + 1 + rnd() % 100;
                            set_notes(&mut model, from, v);
                            if from == to {
                                let mut v2 = notes_of(&model, to);
                                v2.push(new);
                                set_notes(&mut model, to, v2);
                                edits.push(IncrementalKeyEdit {
                                    key: from,
                                    old_notes: vec![old],
                                    new_notes: vec![new],
                                });
                            } else {
                                let mut v2 = notes_of(&model, to);
                                v2.push(new);
                                set_notes(&mut model, to, v2);
                                edits.push(IncrementalKeyEdit {
                                    key: from,
                                    old_notes: vec![old],
                                    new_notes: vec![],
                                });
                                edits.push(IncrementalKeyEdit {
                                    key: to,
                                    old_notes: vec![],
                                    new_notes: vec![new],
                                });
                            }
                        }
                    }
                    _ => {
                        // 批量插入+删除混合在同一 key
                        let key = 58 + (rnd() % 7) as u8;
                        let mut v = notes_of(&model, key);
                        let mut old_notes = Vec::new();
                        let mut new_notes = Vec::new();
                        if !v.is_empty() {
                            let idx = rnd() as usize % v.len();
                            let gone = v.remove(idx);
                            old_notes.push(gone);
                        }
                        for _ in 0..(1 + rnd() % 3) {
                            let start = rnd() % 1000;
                            let note = Note {
                                id: next_id,
                                start_tick: start,
                                end_tick: start + 1 + rnd() % 100,
                                velocity: (rnd() % 127) as u8,
                                track: (rnd() % 4) as u16,
                            };
                            next_id += 1;
                            v.push(note);
                            new_notes.push(note);
                        }
                        set_notes(&mut model, key, v);
                        edits.push(IncrementalKeyEdit {
                            key,
                            old_notes,
                            new_notes,
                        });
                    }
                }
                if !edits.is_empty() {
                    assert!(
                        inc.apply_note_edits(&device, &queue, &uniform_buf, &model, &tv, &edits,)
                            .is_some(),
                        "local={local} step={step}: 增量应用失败 edits={}",
                        edits.len()
                    );
                }
                // 参考：全新 CullState 从当前模型全量上传。
                let mut reference = new_cull(&device, local);
                full_upload(&mut reference, &device, &queue, &uniform_buf, &model, &tv);
                let (inc_raw, inc_sums) = snapshot(&inc, &device, &queue);
                let (ref_raw, ref_sums) = snapshot(&reference, &device, &queue);
                assert_eq!(
                    inc_raw, ref_raw,
                    "local={local} step={step}: 原始层 buffer 与全量重建不一致"
                );
                assert_eq!(
                    inc_sums, ref_sums,
                    "local={local} step={step}: 摘要层 buffer 与全量重建不一致"
                );
            }
        }
    }
}
