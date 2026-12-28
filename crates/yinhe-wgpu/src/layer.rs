use bytemuck::Pod;
use wgpu::*;

use crate::resource::TrackedBuffer;
use crate::vertex::{CurveInstance, DrawInstance, NoteInstance, VelocityBarInstance};

const MIN_CAPACITY: usize = 4096;
/// Maximum instances per GPU buffer chunk.
/// 4M × 32 bytes = 128 MB, well under the 256 MB wgpu limit.
const MAX_PER_CHUNK: usize = 4_000_000;

fn grow_capacity(required: usize) -> usize {
    crate::util::next_capacity(required, MIN_CAPACITY)
}

struct BufferChunk {
    /// RAII 记账：创建计入显存统计，Drop（含扩容替换旧块）自动注销。
    buffer: TrackedBuffer,
    capacity: usize,
}

impl BufferChunk {
    fn ensure_capacity(&mut self, device: &Device, required: usize, instance_size: u64) {
        if required <= self.capacity {
            return;
        }
        let new_cap = grow_capacity(required).min(MAX_PER_CHUNK);
        let new_size = instance_size * new_cap as u64;
        let new_buffer = crate::util::create_vertex_buffer(device, "layer_buffer", new_size);
        // 旧 buffer 随赋值 drop，自动 sub_gpu_resource，无需手动记账。
        self.buffer = new_buffer;
        self.capacity = new_cap;
    }
}

/// A single GPU instance buffer layer with built-in caching and scratch reuse.
///
/// Each layer holds chunked GPU buffers, a scratch `Vec<T>` for building, and a
/// `cache_key` that controls whether `upload()` actually rebuilds.  When
/// instances exceed `MAX_PER_CHUNK`, additional chunks are created
/// automatically.  Layers are drawn in index order (lowest = bottom).
///
/// Generic over the instance type `T` (e.g. `DrawInstance` for decor, or
/// `NoteInstance` for notes) so that both 32-byte and 16-byte instance layouts
/// share the same caching/chunking logic.
/// 一次图层上传的实际写入统计（用于基准/诊断，不计入绘制）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayerUploadStats {
    pub instances: usize,
    pub prepared_bytes: u64,
    pub write_bytes: u64,
    pub write_calls: u32,
}

pub struct LayerSlot<T: Pod> {
    chunks: Vec<BufferChunk>,
    scratch: Vec<T>,
    cache_key: u64,
    count: usize,
    upload_stats: LayerUploadStats,
}

impl<T: Pod> LayerSlot<T> {
    pub fn new(device: &Device) -> Self {
        let instance_size = std::mem::size_of::<T>() as u64;
        let cap = MIN_CAPACITY;
        let size = instance_size * cap as u64;
        let buffer = crate::util::create_vertex_buffer(device, "layer_buffer", size);
        Self {
            chunks: vec![BufferChunk {
                buffer,
                capacity: cap,
            }],
            scratch: Vec::new(),
            cache_key: 0,
            count: 0,
            upload_stats: LayerUploadStats::default(),
        }
    }

    /// 当前图层内容对应的缓存键（0 表示强制/未上传）。
    pub(crate) fn cache_key(&self) -> u64 {
        self.cache_key
    }

    /// Upload with cache: skips rebuild if `cache_key` matches the previous call.
    /// Returns `true` if the layer was actually rebuilt.
    pub fn upload(
        &mut self,
        device: &Device,
        queue: &Queue,
        cache_key: u64,
        build: impl FnOnce(&mut Vec<T>),
    ) -> bool {
        self.upload_stats = LayerUploadStats::default();
        if cache_key == self.cache_key {
            return false;
        }
        self.scratch.clear();
        build(&mut self.scratch);
        self.cache_key = cache_key;
        self.count = self.scratch.len();
        self.flush(device, queue, &[]);
        true
    }

    /// Force rebuild (ignore cache).
    pub fn upload_force(
        &mut self,
        device: &Device,
        queue: &Queue,
        build: impl FnOnce(&mut Vec<T>),
    ) {
        self.upload_stats = LayerUploadStats::default();
        self.scratch.clear();
        build(&mut self.scratch);
        self.count = self.scratch.len();
        self.flush(device, queue, &[]);
        // 强制上传后把 cache_key 归零（0 = 强制语义的值）。否则先前缓存的
        // 键会被保留，后续一次「正常键」上传若与该旧键相同会被误判为命中而
        // 跳过，导致该层停留在 force 时的内容（如拖拽 ghost 结束后不清空）。
        self.cache_key = 0;
    }

    fn ensure_chunks(&mut self, device: &Device, required: usize) {
        let instance_size = std::mem::size_of::<T>() as u64;
        let needed = required.div_ceil(MAX_PER_CHUNK);
        while self.chunks.len() > needed {
            self.chunks.pop();
        }
        while self.chunks.len() < needed {
            let cap = MIN_CAPACITY;
            let size = instance_size * cap as u64;
            let buffer = crate::util::create_vertex_buffer(device, "layer_buffer", size);
            self.chunks.push(BufferChunk {
                buffer,
                capacity: cap,
            });
        }
    }

    // 桌面线程移交完整数组，旧 scratch 正好对应上一次提交的 GPU 内容。
    pub(crate) fn upload_owned(
        &mut self,
        device: &Device,
        queue: &Queue,
        key: u64,
        data: Vec<T>,
    ) -> bool {
        self.upload_stats = LayerUploadStats::default();
        if key != 0 && key == self.cache_key {
            return false;
        }
        let previous = std::mem::replace(&mut self.scratch, data);
        self.cache_key = key;
        self.count = self.scratch.len();
        self.flush(device, queue, if key == 0 { &[] } else { &previous });
        true
    }

    fn flush(&mut self, device: &Device, queue: &Queue, previous: &[T]) {
        self.upload_stats.instances = self.count;
        let instance_size = std::mem::size_of::<T>() as u64;
        self.upload_stats.prepared_bytes = self.count as u64 * instance_size;
        if self.count == 0 {
            return;
        }
        self.ensure_chunks(device, self.count);
        for (i, chunk_instances) in self.scratch[..self.count].chunks(MAX_PER_CHUNK).enumerate() {
            let chunk = &mut self.chunks[i];
            chunk.ensure_capacity(device, chunk_instances.len(), instance_size);
            // 只在布局未变时比较，此时每块容量必然足够，未替换 GPU buffer。
            let bytes = bytemuck::cast_slice(chunk_instances);
            let range = if previous.len() == self.count {
                let base = i * MAX_PER_CHUNK;
                dirty_bytes(
                    bytemuck::cast_slice(&previous[base..base + chunk_instances.len()]),
                    bytes,
                )
            } else {
                0..bytes.len()
            };
            if !range.is_empty() {
                let write_bytes = range.len() as u64;
                queue.write_buffer(&chunk.buffer, range.start as u64, &bytes[range]);
                self.upload_stats.write_bytes += write_bytes;
                self.upload_stats.write_calls += 1;
            }
        }
    }

    pub fn upload_stats(&self) -> LayerUploadStats {
        self.upload_stats
    }

    /// 当前已上传实例（与 GPU 内容一致；缓存命中时仍是上次构建结果）。
    pub fn instances(&self) -> &[T] {
        &self.scratch[..self.count]
    }

    /// Draw this layer into an active render pass.
    /// `index_buffer: Some(..)` 时用 4 顶点 + 共享 index buffer 绘制
    /// （note/velocity 层，顶点 -33%）；None 时普通 6 顶点非索引绘制
    /// （decor/curve 层，数据量小不值得）。
    pub fn draw<'a>(
        &self,
        pass: &mut RenderPass<'a>,
        vertex_slot: u32,
        index_buffer: Option<&Buffer>,
    ) -> u32 {
        if self.count == 0 {
            return 0;
        }
        let mut remaining = self.count;
        let mut commands = 0u32;
        for chunk in &self.chunks {
            let batch_count = remaining.min(MAX_PER_CHUNK);
            if batch_count == 0 {
                break;
            }
            pass.set_vertex_buffer(vertex_slot, chunk.buffer.slice(..));
            if let Some(ib) = index_buffer {
                pass.set_index_buffer(ib.slice(..), IndexFormat::Uint32);
                pass.draw_indexed(0..6, 0, 0..batch_count as u32);
            } else {
                pass.draw(0..6, 0..batch_count as u32);
            }
            commands += 1;
            remaining -= batch_count;
        }
        commands
    }

    pub fn instance_count(&self) -> usize {
        self.count
    }

    /// 供最终合成叠加快照引用当前各分块缓冲区（共享底层 buffer，不复制实例）。
    pub(crate) fn draw_chunks(&self) -> Vec<(Buffer, u32)> {
        if self.count == 0 {
            return Vec::new();
        }
        let mut remaining = self.count;
        let mut out = Vec::new();
        for chunk in &self.chunks {
            let batch = remaining.min(MAX_PER_CHUNK);
            if batch == 0 {
                break;
            }
            out.push((chunk.buffer.inner().clone(), batch as u32));
            remaining -= batch;
        }
        out
    }
}

/// Combine a list of u64 values into a single cache key.
///
/// Callers use this to produce a key that captures all the dependencies
/// of a layer.  Example:
///
/// ```ignore
/// let key = layer_cache_key(&[
///     scroll_x.to_bits() as u64,
///     pixels_per_tick.to_bits() as u64,
///     time_sig_hash,
/// ]);
/// ```
pub fn layer_cache_key(parts: &[u64]) -> u64 {
    let mut h: u64 = 0;
    for &p in parts {
        h = h.wrapping_mul(0x9e3779b97f4a7c15).wrapping_add(p);
    }
    h
}

// ── Type-erased layer ──

/// Layer kind: decor (32B `DrawInstance`), note (16B `NoteInstance`),
/// velocity (16B `VelocityBarInstance`), or curve (32B `CurveInstance` — automation SDF lines/curves).
/// `CurveOverlay` 同 `Curve` 的实例布局，但用预乘 alpha + Max 混合的叠加管线绘制。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerKind {
    Decor,
    Note,
    Velocity,
    Curve,
    CurveOverlay,
}

/// Type-erased layer slot that can hold `DrawInstance`, `NoteInstance`, `VelocityBarInstance`, or `CurveInstance`.
pub enum AnyLayer {
    Decor(LayerSlot<DrawInstance>),
    Note(LayerSlot<NoteInstance>),
    Velocity(LayerSlot<VelocityBarInstance>),
    Curve(LayerSlot<CurveInstance>),
    CurveOverlay(LayerSlot<CurveInstance>),
}

impl AnyLayer {
    pub(crate) fn new(device: &Device, kind: LayerKind) -> Self {
        match kind {
            LayerKind::Decor => AnyLayer::Decor(LayerSlot::new(device)),
            LayerKind::Note => AnyLayer::Note(LayerSlot::new(device)),
            LayerKind::Velocity => AnyLayer::Velocity(LayerSlot::new(device)),
            LayerKind::Curve => AnyLayer::Curve(LayerSlot::new(device)),
            LayerKind::CurveOverlay => AnyLayer::CurveOverlay(LayerSlot::new(device)),
        }
    }

    pub(crate) fn kind(&self) -> LayerKind {
        match self {
            AnyLayer::Decor(_) => LayerKind::Decor,
            AnyLayer::Note(_) => LayerKind::Note,
            AnyLayer::Velocity(_) => LayerKind::Velocity,
            AnyLayer::Curve(_) => LayerKind::Curve,
            AnyLayer::CurveOverlay(_) => LayerKind::CurveOverlay,
        }
    }

    pub(crate) fn draw<'a>(
        &self,
        pass: &mut RenderPass<'a>,
        vertex_slot: u32,
        index_buffer: Option<&Buffer>,
    ) -> u32 {
        match self {
            AnyLayer::Decor(l) => l.draw(pass, vertex_slot, None),
            AnyLayer::Note(l) => l.draw(pass, vertex_slot, index_buffer),
            AnyLayer::Velocity(l) => l.draw(pass, vertex_slot, index_buffer),
            AnyLayer::Curve(l) => l.draw(pass, vertex_slot, None),
            AnyLayer::CurveOverlay(l) => l.draw(pass, vertex_slot, None),
        }
    }
}

#[cfg(test)]
#[path = "layer_probe.rs"]
mod probe;

// 比较整块，保留单次写入。块长同时对齐 12 字节音符和 wgpu 的 4 字节写入。
fn dirty_bytes(old: &[u8], new: &[u8]) -> std::ops::Range<usize> {
    const BLOCK: usize = 3072;
    debug_assert_eq!(old.len(), new.len());
    let mut start = 0;
    while start + BLOCK <= new.len() && old[start..start + BLOCK] == new[start..start + BLOCK] {
        start += BLOCK;
    }
    let mut end = new.len();
    while end - start >= BLOCK && old[end - BLOCK..end] == new[end - BLOCK..end] {
        end -= BLOCK;
    }
    if end - start < BLOCK && old[start..end] == new[start..end] {
        return 0..0;
    }
    start..end
}
