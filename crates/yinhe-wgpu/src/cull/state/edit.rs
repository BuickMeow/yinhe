//! 单音符/批量编辑的 GPU 增量上传：原始实例分段替换 + 全部保留档摘要段级更新。
//!
//! 输入是相对上次上传的净变化（每 key：旧版本/被删/移出的音符 + 新版本/
//! 新增/移入的音符）。原始层按 GPU 排序全序计算旧/新下标：下标不变时只写
//! 变化项；发生重排或数量变化时分配新 buffer，经 GPU 拷贝保留未变段并写入
//! 新段，避免 CPU 重传整键。摘要层按块聚合并合并脏块范围，只替换受影响摘要
//! 段；所有保留档都从当前音符源重算脏块，不从下级赢家推导上级票数。

pub(crate) mod plan;

use std::collections::HashSet;

use wgpu::*;
use yinhe_types::{Note, NoteSource};

use super::CullState;
use crate::cull::summary::PatchError;

pub(crate) use plan::RawEditPlan;
use plan::{
    RawPlanError, plan_filtered_hidden_key_edit, plan_filtered_raw_key_edit, plan_hidden_key_edit,
    plan_raw_key_edit, plan_summary_key_edit,
};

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

impl CullState {
    /// 同步原始层的局部轨道过滤表（None = 全轨模式）。
    pub(crate) fn set_raw_track_filter(&mut self, filter: Option<&[bool]>) {
        self.raw.set_track_filter(filter);
    }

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
        old_hidden_ids: Option<&HashSet<u32>>,
    ) -> Option<GpuEditStats> {
        let mut total = GpuEditStats::default();
        for edit in edits {
            let key = edit.key;
            let old_count = self.raw.count(key);
            let (plan, new_shadow) = if let Some(filter) = self.raw.track_filter() {
                let Some(shadow) = self.raw.partial_shadow(key) else {
                    tracing::error!("[cull-edit] key {key} 缺少局部轨道 shadow");
                    return None;
                };
                match plan_filtered_raw_key_edit(
                    key,
                    shadow,
                    old_count,
                    &edit.old_notes,
                    &edit.new_notes,
                    filter,
                    self.raw.buffer(key).is_some(),
                ) {
                    Ok((plan, shadow)) => (plan, shadow),
                    Err(RawPlanError::OutOfBounds) => {
                        tracing::error!("[cull-edit] key {key} 局部轨道下标计划越界");
                        return None;
                    }
                    Err(RawPlanError::CopyPlanStalled) => {
                        tracing::error!("[cull-edit] key {key} 局部轨道拷贝计划停滞");
                        return None;
                    }
                }
            } else {
                let raw_len = midi_src.key_notes(key).len();
                let current_count = raw_len
                    .saturating_add(midi_src.region_note_count(key))
                    .min(u32::MAX as usize) as u32;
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
                    midi_src,
                    key,
                    old_count,
                    current_count,
                    &edit.old_notes,
                    &edit.new_notes,
                    self.raw.buffer(key).is_some(),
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
                (plan, None)
            };
            let raw = {
                let shared = self.shared.bindings(uniform_buffer);
                self.raw
                    .apply_edit_plan(device, queue, &shared, key, plan)?
            };
            if let Some(shadow) = new_shadow {
                self.raw.set_partial_shadow(key, shadow);
            }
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
                old_hidden_ids,
            )?;
            total.add_assign(summary);
        }
        self.notes_dirty = true;
        Some(total)
    }

    /// 隐藏位局部更新：只写受影响音符的 12B 实例，不重建整 key 缓冲。
    /// 前置条件：GPU raw 已包含全量模型音符（隐藏也保留并带位标记）。
    pub(crate) fn apply_hidden_toggles(
        &mut self,
        device: &Device,
        queue: &Queue,
        uniform_buffer: &Buffer,
        midi_src: &dyn NoteSource,
        toggles: &[(u8, Note, bool)],
    ) -> Option<GpuEditStats> {
        let mut by_key: [Vec<(Note, bool)>; yinhe_types::KEY_COUNT] =
            std::array::from_fn(|_| Vec::new());
        for &(key, note, hidden) in toggles {
            by_key[key as usize].push((note, hidden));
        }
        let mut total = GpuEditStats::default();
        for (ki, key_toggles) in by_key.iter().enumerate() {
            if key_toggles.is_empty() {
                continue;
            }
            let key = ki as u8;
            let plan = if let Some(filter) = self.raw.track_filter() {
                let Some(shadow) = self.raw.partial_shadow(key) else {
                    tracing::error!("[cull-hidden] key {key} 缺少局部轨道 shadow");
                    return None;
                };
                let bucket_index = self.raw.bucket_index_clone(key);
                match plan_filtered_hidden_key_edit(key, shadow, key_toggles, filter, bucket_index)
                {
                    Ok(plan) => plan,
                    Err(e) => {
                        tracing::error!("[cull-hidden] key {key} 局部隐藏位计划失败：{e:?}");
                        return None;
                    }
                }
            } else {
                let count = self.raw.count(key);
                match plan_hidden_key_edit(midi_src, key, count, key_toggles) {
                    Ok(plan) => plan,
                    Err(e) => {
                        tracing::error!("[cull-hidden] key {key} 隐藏位计划失败：{e:?}");
                        return None;
                    }
                }
            };
            let shared = self.shared.bindings(uniform_buffer);
            let stats = self
                .raw
                .apply_edit_plan(device, queue, &shared, key, plan)?;
            total.add_assign(stats);
        }
        self.notes_dirty = true;
        Some(total)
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
        old_hidden_ids: Option<&HashSet<u32>>,
    ) -> Option<GpuEditStats> {
        let mut total = GpuEditStats::default();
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
                level.block_ticks(),
                level.count(key),
                level.block_presence(key),
                old_hidden_ids,
            )?;
            if plan.patches.is_empty() {
                continue;
            }
            let shared = self.shared.bindings(uniform_buffer);
            let Some(level) = self.summary_levels.get_mut(level_idx) else {
                break;
            };
            match level.apply_key_patches(
                device,
                queue,
                &shared,
                key,
                plan.new_total,
                &plan.patches,
            ) {
                Ok(s) => {
                    level.set_block_presence(key, plan.new_presence);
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
