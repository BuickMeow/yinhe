//! GPU Timestamp Query 异步计时（仅渐进批次）。
//!
//! 通过 Render/Compute Pass 的 `timestamp_writes` 记录四个时间点：
//! compute 开始/结束、render 开始/结束；结果 resolve 到缓冲后异步 map 读回，
//! 不阻塞主线程。设备不支持 `TIMESTAMP_QUERY` 时返回 `None`，由上层退回
//! 完成窗口估计。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use wgpu::*;

/// 每次测量写 4 个时间戳。
pub(crate) const TIMESTAMP_QUERY_COUNT: u32 = 4;
pub(crate) const TS_COMPUTE_BEGIN: u32 = 0;
pub(crate) const TS_COMPUTE_END: u32 = 1;
pub(crate) const TS_RENDER_BEGIN: u32 = 2;
pub(crate) const TS_RENDER_END: u32 = 3;

/// 一笔渐进批次的实际 GPU 耗时（毫秒）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GpuPassTiming {
    pub chunks: u64,
    pub total_ms: f64,
    pub compute_ms: f64,
    pub render_ms: f64,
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
    recording_chunks: Option<u64>,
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
        })
    }

    /// 开始一笔测量；已有未读回结果或正在记录时返回 None（本批跳过计时）。
    pub(crate) fn start(&mut self, chunks: u64) -> Option<QuerySet> {
        if self.pending.is_some() || self.recording_chunks.is_some() {
            return None;
        }
        self.recording_chunks = Some(chunks);
        Some(self.query_set.clone())
    }

    pub(crate) fn cancel_recording(&mut self) {
        self.recording_chunks = None;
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

    /// `queue.submit` 之后调用，发起异步 map。
    pub(crate) fn after_submit(&mut self) {
        let Some(chunks) = self.recording_chunks.take() else {
            return;
        };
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

    /// 非阻塞取回上一笔已经 map 完成的结果（调用方需先 `device.poll(Poll)`）。
    pub(crate) fn take_timing(&mut self) -> Option<GpuPassTiming> {
        let pending = self.pending.as_ref()?;
        if !pending.done.load(Ordering::Acquire) {
            return None;
        }
        let pending = self.pending.take()?;
        let slice = self.readback_buffer.slice(..);
        let view = slice.get_mapped_range().ok()?;
        if view.len() < 32 {
            drop(view);
            self.readback_buffer.unmap();
            return None;
        }
        let mut ts = [0u64; 4];
        for (i, slot) in ts.iter_mut().enumerate() {
            let b = &view[i * 8..i * 8 + 8];
            *slot = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        }
        drop(view);
        self.readback_buffer.unmap();
        let [t0, t1, t2, t3] = ts;
        if self.period_ns <= 0.0 || t3 <= t0 || t1 < t0 || t3 < t2 {
            return None;
        }
        let ms = |delta: u64| delta as f64 * self.period_ns / 1_000_000.0;
        Some(GpuPassTiming {
            chunks: pending.chunks,
            total_ms: ms(t3.saturating_sub(t0)),
            compute_ms: ms(t1.saturating_sub(t0)),
            render_ms: ms(t3.saturating_sub(t2)),
        })
    }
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
