//! GPU Timestamp Query 异步计时（渐进批次与整帧 cull/draw 路径）。
//!
//! 通过 Render/Compute Pass 的 `timestamp_writes` 记录四个时间点：
//! compute 开始/结束、render 开始/结束；结果 resolve 到缓冲后异步 map 读回，
//! 不阻塞主线程。设备不支持 `TIMESTAMP_QUERY` 时返回 `None`，由上层退回
//! 完成窗口估计。
//!
//! 读回状态用 [`GpuTimingPoll`] 区分「尚无结果 / 正在等待 / 有效耗时 /
//! 时间戳无效」，上层据此在 Apple Metal 偶发返回 0 槽位时立即退回完成窗口
//! 反馈，而不是永久关闭兜底路径。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use wgpu::*;

/// 每次测量写 4 个时间戳。
pub(crate) const TIMESTAMP_QUERY_COUNT: u32 = 4;
pub(crate) const TS_COMPUTE_BEGIN: u32 = 0;
pub(crate) const TS_COMPUTE_END: u32 = 1;
pub(crate) const TS_RENDER_BEGIN: u32 = 2;
pub(crate) const TS_RENDER_END: u32 = 3;

/// 一笔工作提交的实际 GPU 耗时（毫秒）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GpuPassTiming {
    pub chunks: u64,
    pub total_ms: f64,
    pub compute_ms: f64,
    pub render_ms: f64,
}

/// 时间戳查询状态。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GpuTimingPoll {
    /// 没有正在等待或刚完成的结果。
    Idle,
    /// 已提交测量，GPU/映射尚未完成。
    Pending,
    /// 成功读回一笔有效耗时。
    Ready(GpuPassTiming),
    /// 已提交的测量完成但时间戳无效（例如 Metal 返回 0 槽位）。
    Invalid,
}

struct PendingReadback {
    done: Arc<AtomicBool>,
    chunks: u64,
}

pub(crate) struct GpuPassTimer {
    query_set: QuerySet,
    resolve_buffer: Buffer,
    readback_buffer: Buffer,
    period_ns: f64,
    pending: Option<PendingReadback>,
    /// 正在编码的提交（start 后、mark_encoded 前）。
    recording_chunks: Option<u64>,
    /// 已编码 resolve 但尚未发起 map_async（等待调用方 queue.submit 后通知）。
    encoded_chunks: Option<u64>,
    /// 已完成但尚未被上层取走的结果：`Ok` 有效、`Err` 无效。
    finished: Option<Result<GpuPassTiming, ()>>,
}

impl GpuPassTimer {
    pub(crate) fn new(device: &Device, queue: &Queue) -> Option<Self> {
        if !device.features().contains(Features::TIMESTAMP_QUERY) {
            return None;
        }
        let query_set = device.create_query_set(&QuerySetDescriptor {
            label: Some("pr_progressive_ts_query"),
            ty: QueryType::Timestamp,
            count: TIMESTAMP_QUERY_COUNT,
        });
        let bytes = u64::from(TIMESTAMP_QUERY_COUNT) * 8;
        let resolve_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("pr_progressive_ts_resolve"),
            size: bytes,
            usage: BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("pr_progressive_ts_readback"),
            size: bytes,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Some(Self {
            query_set,
            resolve_buffer,
            readback_buffer,
            period_ns: f64::from(queue.get_timestamp_period()).max(0.0),
            pending: None,
            recording_chunks: None,
            encoded_chunks: None,
            finished: None,
        })
    }

    /// 尝试收掉一笔已经完成 map 的 pending，把结果存入 `finished`。
    /// 返回 true 表示仍有一笔在途 pending（本批不能开始计时）。
    fn harvest_pending(&mut self) -> bool {
        let Some(pending) = self.pending.as_ref() else {
            return false;
        };
        if !pending.done.load(Ordering::Acquire) {
            return true;
        }
        let pending = self.pending.take().expect("pending checked above");
        let result = self.read_result(pending.chunks);
        // 无效结果会覆盖上一笔未读结果；每帧都有 poll，不会累积。
        self.finished = Some(result);
        false
    }

    fn read_result(&self, chunks: u64) -> Result<GpuPassTiming, ()> {
        let slice = self.readback_buffer.slice(..);
        let view = slice.get_mapped_range().map_err(|_| ())?;
        if view.len() < 32 {
            drop(view);
            self.readback_buffer.unmap();
            return Err(());
        }
        let mut ts = [0u64; 4];
        for (i, slot) in ts.iter_mut().enumerate() {
            let b = &view[i * 8..i * 8 + 8];
            *slot = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        }
        drop(view);
        self.readback_buffer.unmap();
        let [t0, t1, t2, t3] = ts;
        if self.period_ns <= 0.0 {
            return Err(());
        }
        let ms = |delta: u64| delta as f64 * self.period_ns / 1_000_000.0;
        // 整帧无 cull dispatch（缓存命中）时 compute 两个槽位保持 0，只测 render。
        let compute_absent = t0 == 0 && t1 == 0;
        let compute_ok = compute_absent || (t1 >= t0 && t0 > 0);
        let valid = compute_ok
            && t3 > 0
            && t3 > t2
            && (compute_absent || t3 >= t0)
            && (t2 == 0 || t3 >= t2);
        if !valid {
            return Err(());
        }
        let total_ms = if compute_absent {
            ms(t3.saturating_sub(t2))
        } else {
            ms(t3.saturating_sub(t0))
        };
        let compute_ms = if compute_absent {
            0.0
        } else {
            ms(t1.saturating_sub(t0))
        };
        let render_ms = ms(t3.saturating_sub(t2));
        Ok(GpuPassTiming {
            chunks,
            total_ms,
            compute_ms,
            render_ms,
        })
    }

    /// 开始一笔测量；已有在途未读回结果或正在记录时返回 None（本批跳过计时）。
    pub(crate) fn start(&mut self, chunks: u64) -> Option<QuerySet> {
        if self.recording_chunks.is_some() || self.encoded_chunks.is_some() {
            return None;
        }
        if self.harvest_pending() {
            return None;
        }
        self.recording_chunks = Some(chunks);
        Some(self.query_set.clone())
    }

    pub(crate) fn cancel_recording(&mut self) {
        self.recording_chunks = None;
        self.encoded_chunks = None;
    }

    /// 已把 resolve/copy 编进 encoder；等待 queue.submit 后调用 `after_submit`。
    pub(crate) fn mark_encoded(&mut self) {
        if let Some(chunks) = self.recording_chunks.take() {
            self.encoded_chunks = Some(chunks);
        }
    }

    fn begin_map(&mut self, chunks: u64) {
        let done = Arc::new(AtomicBool::new(false));
        let done2 = Arc::clone(&done);
        self.readback_buffer
            .slice(..)
            .map_async(MapMode::Read, move |result| {
                if let Err(e) = result {
                    tracing::warn!("GPU timestamp readback map failed: {e}");
                }
                done2.store(true, Ordering::Release);
            });
        self.pending = Some(PendingReadback { done, chunks });
    }

    /// 在提交前把 query set resolve 并拷贝到 map-read 缓冲。
    pub(crate) fn encode_resolve(&self, encoder: &mut CommandEncoder) {
        encoder.resolve_query_set(
            &self.query_set,
            0..TIMESTAMP_QUERY_COUNT,
            &self.resolve_buffer,
            0,
        );
        encoder.copy_buffer_to_buffer(
            &self.resolve_buffer,
            0,
            &self.readback_buffer,
            0,
            u64::from(TIMESTAMP_QUERY_COUNT) * 8,
        );
    }

    /// `queue.submit` 之后调用，发起异步 map。未调用时 `poll` 会在下一帧补发起。
    pub(crate) fn after_submit(&mut self) {
        let Some(chunks) = self.encoded_chunks.take() else {
            return;
        };
        // 正常情况下提交前已 harvest；万一仍有已完成 pending，先读掉再复用缓冲。
        self.harvest_pending();
        self.begin_map(chunks);
    }

    /// 非阻塞查询时间戳结果（调用方保持每帧 `device.poll(Poll)`）。
    pub(crate) fn poll(&mut self) -> GpuTimingPoll {
        if let Some(result) = self.finished.take() {
            return match result {
                Ok(timing) => GpuTimingPoll::Ready(timing),
                Err(()) => GpuTimingPoll::Invalid,
            };
        }
        // 调用方没有在 submit 后调用 after_submit：若上一帧已提交，这里补发起 map。
        if let Some(chunks) = self.encoded_chunks.take() {
            self.begin_map(chunks);
            return GpuTimingPoll::Pending;
        }
        let Some(pending) = self.pending.as_ref() else {
            return GpuTimingPoll::Idle;
        };
        if !pending.done.load(Ordering::Acquire) {
            return GpuTimingPoll::Pending;
        }
        let pending = self.pending.take().expect("pending checked above");
        match self.read_result(pending.chunks) {
            Ok(timing) => GpuTimingPoll::Ready(timing),
            Err(()) => GpuTimingPoll::Invalid,
        }
    }
}

/// 在渲染目标上写一个无绘制操作的 RenderPass 开始时间戳作为整体收尾标记。
///
/// Apple Metal 的 RenderPass SBA 只可靠写入 pass 开始时间戳（endOfFragment
/// 可能保持 0）；紧随其后的空 render pass 开始时间戳可作为整体结束标记。
pub(crate) fn encode_render_end_marker(
    encoder: &mut CommandEncoder,
    target: &TextureView,
    query_set: &QuerySet,
) {
    let end_ts = RenderPassTimestampWrites {
        query_set,
        beginning_of_pass_write_index: Some(TS_RENDER_END),
        end_of_pass_write_index: None,
    };
    let _pass = encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("gpu_ts_end_marker"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            depth_slice: None,
            ops: Operations {
                load: LoadOp::Load,
                store: StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: Some(end_ts),
        ..Default::default()
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timing_requires_supported_device_feature() {
        let instance = Instance::default();
        let Some(adapter) = pollster::block_on(instance.request_adapter(&Default::default())).ok()
        else {
            return;
        };
        let supported = adapter.features().contains(Features::TIMESTAMP_QUERY);
        let desc = DeviceDescriptor {
            required_features: if supported {
                Features::TIMESTAMP_QUERY
            } else {
                Features::empty()
            },
            ..Default::default()
        };
        let Some((device, queue)) = pollster::block_on(adapter.request_device(&desc)).ok() else {
            return;
        };
        let timer = GpuPassTimer::new(&device, &queue);
        assert_eq!(timer.is_some(), supported);
    }
}
