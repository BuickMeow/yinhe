//! D 架构（局部候选工作区）GPU 缓冲池：在途槽位、容量、对齐、切片、回收与统计。
//!
//! 这里不持有音符身份、文档修订或轨道/摘要业务规则：每帧由调用方给出每个
//! key 需要的 chunk 数与 args 字节布局，由工作区按 256B 对齐切出可见索引区与
//! 绘制参数区。槽位直到 GPU 提交完成回调递减 `pending` 前不会复用，全部在途
//! 时 poll 等待回收，绝不覆盖仍被 GPU 读取的输出。

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use wgpu::*;
use yinhe_types::KEY_COUNT;

use crate::resource::{GpuBudget, GpuBudgetError, TrackedBuffer};

/// 在途槽位数：与典型桌面双缓冲/三缓冲匹配。
const WORKSPACE_RING: usize = 3;
const WORKSPACE_ALIGN: u64 = 256;

/// 单个 key 在本帧工作区中的切片位置与尺寸参数。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct KeyWorkspace {
    pub(crate) visible_offset: u64,
    pub(crate) args_offset: u64,
    pub(crate) chunks: u32,
    pub(crate) slot: usize,
    /// 本 key 本帧 args 每 chunk 字节数：40（标准）/60（含压紧 prepass 元数据）。
    pub(crate) args_per_chunk: u64,
}

impl KeyWorkspace {
    pub(crate) fn visible_bytes(&self) -> u64 {
        u64::from(self.chunks) * 256 * std::mem::size_of::<u32>() as u64
    }

    pub(crate) fn args_bytes(&self) -> u64 {
        u64::from(self.chunks) * self.args_per_chunk
    }
}

/// 本帧参与布局的 key：`(key, chunk 数, 每 chunk args 字节数)`。
pub(crate) type FrameKey = (u8, u32, u64);

struct WorkspaceSlot {
    visible: TrackedBuffer,
    args: TrackedBuffer,
    /// 已提交但 GPU 尚未完成的帧/绘制次数（on_submitted_work_done 回调递减）。
    pending: Arc<AtomicU32>,
}

fn align_up(value: u64, align: u64) -> u64 {
    (value + align - 1) & !(align - 1)
}

/// 纯切片规划：给定本帧各 key 需求，计算两块连续区域的内部偏移与总需求。
/// 返回的 layouts 尚未标记槽位编号。
pub(crate) fn plan_frame_slices(
    entries: &[FrameKey],
) -> (u64, u64, [Option<KeyWorkspace>; KEY_COUNT]) {
    let mut layouts = [None; KEY_COUNT];
    let mut vis_cursor = 0u64;
    let mut args_cursor = 0u64;
    for &(key, chunks, args_per_chunk) in entries {
        if chunks == 0 || usize::from(key) >= KEY_COUNT {
            continue;
        }
        let mut layout = KeyWorkspace {
            visible_offset: vis_cursor,
            args_offset: 0,
            chunks,
            slot: 0,
            args_per_chunk,
        };
        vis_cursor = vis_cursor.saturating_add(layout.visible_bytes());
        args_cursor = align_up(args_cursor, WORKSPACE_ALIGN);
        layout.args_offset = args_cursor;
        args_cursor = args_cursor.saturating_add(layout.args_bytes());
        layouts[key as usize] = Some(layout);
    }
    (vis_cursor, align_up(args_cursor, WORKSPACE_ALIGN), layouts)
}

/// 局部工作区缓冲池：-owned 槽位、帧布局与在途状态。
pub(crate) struct WorkspacePool {
    device: Device,
    use_indirect: bool,
    slots: Vec<Option<WorkspaceSlot>>,
    frame_layouts: [Option<KeyWorkspace>; KEY_COUNT],
    last_slot: Option<usize>,
    allocations: u32,
    peak_bytes: u64,
}

impl WorkspacePool {
    pub(crate) fn new(device: &Device, use_indirect: bool) -> Self {
        Self {
            device: device.clone(),
            use_indirect,
            slots: (0..WORKSPACE_RING).map(|_| None).collect(),
            frame_layouts: [None; KEY_COUNT],
            last_slot: None,
            allocations: 0,
            peak_bytes: 0,
        }
    }

    pub(crate) fn clear(&mut self) {
        for slot in &mut self.slots {
            *slot = None;
        }
        self.frame_layouts = [None; KEY_COUNT];
        self.last_slot = None;
        self.allocations = 0;
        self.peak_bytes = 0;
    }

    /// `(分配次数, 常驻字节, 峰值字节, 未完成槽位数, 最近帧槽位字节)`。
    pub(crate) fn stats(&self) -> (u32, u64, u64, u32, u64) {
        let resident: u64 = self
            .slots
            .iter()
            .flatten()
            .map(|ws| ws.visible.size() + ws.args.size())
            .sum();
        let in_flight = self
            .slots
            .iter()
            .flatten()
            .filter(|ws| ws.pending.load(Ordering::Acquire) > 0)
            .count() as u32;
        let last_bytes = self
            .last_slot
            .and_then(|i| self.slots.get(i).and_then(|s| s.as_ref()))
            .map(|ws| ws.visible.size() + ws.args.size())
            .unwrap_or(0);
        (
            self.allocations,
            resident,
            self.peak_bytes,
            in_flight,
            last_bytes,
        )
    }

    pub(crate) fn frame_layout(&self, key: u8) -> Option<KeyWorkspace> {
        self.frame_layouts.get(key as usize).copied().flatten()
    }

    /// 本帧布局中该 key 的可见索引切片 `(buffer, offset, size)`。
    pub(crate) fn visible_binding(
        &self,
        layout: KeyWorkspace,
    ) -> Option<(&TrackedBuffer, u64, u64)> {
        let slot = self.slots.get(layout.slot)?.as_ref()?;
        Some((&slot.visible, layout.visible_offset, layout.visible_bytes()))
    }

    /// 本帧布局中该 key 的 args 切片 `(buffer, offset, size)`。
    pub(crate) fn args_binding(&self, layout: KeyWorkspace) -> Option<(&TrackedBuffer, u64, u64)> {
        let slot = self.slots.get(layout.slot)?.as_ref()?;
        Some((&slot.args, layout.args_offset, layout.args_bytes()))
    }

    /// 本帧布局中该 key 的 args buffer 与相对起点（供 multi_draw/readback）。
    pub(crate) fn args_source(&self, layout: KeyWorkspace) -> Option<(Buffer, u64)> {
        let slot = self.slots.get(layout.slot)?.as_ref()?;
        Some((slot.args.inner().clone(), layout.args_offset))
    }

    /// 开始空本帧（零候选）：不保留旧布局，也不登记提交。
    pub(crate) fn clear_frame(&mut self) {
        self.frame_layouts = [None; KEY_COUNT];
        self.last_slot = None;
    }

    /// 按本帧 entries 规划并占用一个槽位；布局写入 `frame_layouts`。
    pub(crate) fn begin_frame(
        &mut self,
        budget: &GpuBudget,
        entries: &[FrameKey],
    ) -> Result<usize, GpuBudgetError> {
        let (needed_visible, needed_args, mut layouts) = plan_frame_slices(entries);
        let slot = self.acquire(budget, needed_visible, needed_args)?;
        for layout in layouts.iter_mut().flatten() {
            layout.slot = slot;
        }
        self.frame_layouts = layouts;
        self.last_slot = Some(slot);
        Ok(slot)
    }

    /// 获取/扩容槽位；优先复用 GPU 已完成的槽位，全部在途才 poll 回收。
    fn acquire(
        &mut self,
        budget: &GpuBudget,
        needed_visible: u64,
        needed_args: u64,
    ) -> Result<usize, GpuBudgetError> {
        loop {
            let mut chosen = None;
            let mut all_busy = true;
            for (i, slot) in self.slots.iter().enumerate() {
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
            let need_alloc = match &self.slots[idx] {
                None => true,
                Some(ws) => ws.visible.size() < needed_visible || ws.args.size() < needed_args,
            };
            if need_alloc {
                let pending = self.slots[idx]
                    .as_ref()
                    .map(|ws| Arc::clone(&ws.pending))
                    .unwrap_or_else(|| Arc::new(AtomicU32::new(0)));
                if pending.load(Ordering::Acquire) > 0 {
                    continue;
                }
                // 先释放旧缓冲再按预算检查新分配，避免瞬时双份峰值。
                self.slots[idx] = None;
                let vis_cap = needed_visible
                    .max(64 * 256 * 4)
                    .checked_next_power_of_two()
                    .ok_or(GpuBudgetError::AllocationTooLarge {
                        requested: u64::MAX,
                        limit: budget.max_allocation_hint(),
                    })?;
                let args_cap = needed_args.max(1024).checked_next_power_of_two().ok_or(
                    GpuBudgetError::AllocationTooLarge {
                        requested: u64::MAX,
                        limit: budget.max_allocation_hint(),
                    },
                )?;
                budget.reserve(vis_cap + args_cap)?;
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
                self.slots[idx] = Some(WorkspaceSlot {
                    visible,
                    args,
                    pending,
                });
                self.allocations += 1;
                let resident: u64 = self
                    .slots
                    .iter()
                    .flatten()
                    .map(|ws| ws.visible.size() + ws.args.size())
                    .sum();
                self.peak_bytes = self.peak_bytes.max(resident);
            }
            return Ok(idx);
        }
    }

    /// 每帧提交后调用一次：为最近使用的槽位登记一次在途引用，GPU 完成后递减。
    /// 跳帧绘制（dispatch skip）也会登记，避免写新数据覆盖仍被旧绘制命令读取的输出。
    pub(crate) fn frame_submitted(&self, queue: &Queue) {
        let Some(slot_idx) = self.last_slot else {
            return;
        };
        let Some(Some(ws)) = self.slots.get(slot_idx) else {
            return;
        };
        let pending = Arc::clone(&ws.pending);
        pending.fetch_add(1, Ordering::AcqRel);
        queue.on_submitted_work_done(move || {
            pending.fetch_sub(1, Ordering::AcqRel);
        });
    }
}

#[cfg(test)]
mod tests;
