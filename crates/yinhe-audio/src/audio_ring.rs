use std::cell::UnsafeCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Inner {
    data: Box<[UnsafeCell<f32>]>,
    capacity: usize,
    read: AtomicUsize,
    write: AtomicUsize,
}

unsafe impl Sync for Inner {}

/// Single-producer/single-consumer audio ring buffer.
///
/// Capacity must be a power of two. The producer and consumer indices are
/// monotonically increasing counters; wrapping is done only when indexing.
pub(crate) struct AudioRing {
    inner: Arc<Inner>,
}

pub(crate) struct AudioRingProducer {
    inner: Arc<Inner>,
}

pub(crate) struct AudioRingConsumer {
    inner: Arc<Inner>,
}

impl AudioRing {
    pub(crate) fn new(capacity: usize) -> Self {
        // 调用方（spawn.rs::RING_CAPACITY）已经在编译期用 const 断言保证 power-of-two，
        // 这里仅保留 dev 构建下的防御性检查；release 下为零开销。
        debug_assert!(capacity.is_power_of_two());
        debug_assert!(capacity > 0);
        let data = (0..capacity)
            .map(|_| UnsafeCell::new(0.0))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            inner: Arc::new(Inner {
                data,
                capacity,
                read: AtomicUsize::new(0),
                write: AtomicUsize::new(0),
            }),
        }
    }

    pub(crate) fn split(self) -> (AudioRingProducer, AudioRingConsumer) {
        (
            AudioRingProducer {
                inner: Arc::clone(&self.inner),
            },
            AudioRingConsumer { inner: self.inner },
        )
    }
}

impl AudioRingProducer {
    #[inline]
    pub(crate) fn capacity(&self) -> usize {
        self.inner.capacity
    }

    /// 当前写入计数（单调递增，不取模）。
    /// 配合 `AudioRingConsumer::discard_before` 实现竞态安全的"清空"：
    /// 以此刻写入计数为边界，之后推入的音频全部保留。
    #[inline]
    pub(crate) fn write_position(&self) -> usize {
        self.inner.write.load(Ordering::Relaxed)
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        let read = self.inner.read.load(Ordering::Acquire);
        let write = self.inner.write.load(Ordering::Relaxed);
        write.wrapping_sub(read)
    }

    #[inline]
    pub(crate) fn free_space(&self) -> usize {
        self.capacity().saturating_sub(self.len())
    }

    /// 清空边界 `marker` 之后推入、且尚未被消费者读取的音频样本数。
    ///
    /// seek/reload 用 `write_position()` 作为清空边界：边界之前的是旧音频，
    /// cpal 回调 ack 时会用 `discard_before` 丢弃。预缓冲目标只能按边界之后
    /// 尚未消费的音频计算，否则 seek 后旧音频仍计入 `len()`，渲染器误以为
    /// 缓冲已满而停产，等 ack 清掉旧音频后就缺一块（每次跳转开头缺音频）。
    ///
    /// 返回 `write - marker` 与未消费数 `write - read` 的较小值：消费者越过
    /// 边界后（`read > marker`）缓冲区里剩下的全是新音频，此时以未消费数为准。
    /// 只读取 `read`/`write`，绝不推进消费者指针。
    #[inline]
    pub(crate) fn unconsumed_after(&self, marker: usize) -> usize {
        let read = self.inner.read.load(Ordering::Acquire);
        let write = self.inner.write.load(Ordering::Relaxed);
        write.wrapping_sub(marker).min(write.wrapping_sub(read))
    }

    pub(crate) fn push_slice(&mut self, input: &[f32]) -> usize {
        let read = self.inner.read.load(Ordering::Acquire);
        let write = self.inner.write.load(Ordering::Relaxed);
        let available = self.inner.capacity - write.wrapping_sub(read);
        let count = input.len().min(available);
        if count == 0 {
            return 0;
        }

        unsafe {
            copy_into_ring(&self.inner, write, &input[..count]);
        }
        self.inner
            .write
            .store(write.wrapping_add(count), Ordering::Release);
        count
    }
}

impl AudioRingConsumer {
    pub(crate) fn pop_into(&mut self, output: &mut [f32]) -> usize {
        let write = self.inner.write.load(Ordering::Acquire);
        let read = self.inner.read.load(Ordering::Relaxed);
        let available = write.wrapping_sub(read);
        let count = output.len().min(available);
        if count == 0 {
            return 0;
        }

        unsafe {
            copy_from_ring(&self.inner, read, &mut output[..count]);
        }
        self.inner
            .read
            .store(read.wrapping_add(count), Ordering::Release);
        count
    }

    /// 丢弃 `write_at_clear` 之前的所有缓冲内容，保留之后推入的音频。
    ///
    /// `write_at_clear` 取自已清空瞬间的 `AudioRingProducer::write_position()`。
    /// seek/play 存在竞态：渲染器可能在 cpal 回调 ack 之前就把新音频推入 ring，
    /// 此时整体 clear 会把新播放位置的开头一起丢掉（第二次播放开头缺失的根因）。
    /// 改为只丢弃边界前的内容，边界后的新音频原样保留。
    pub(crate) fn discard_before(&mut self, write_at_clear: usize) -> usize {
        let read = self.inner.read.load(Ordering::Relaxed);
        let stale = write_at_clear.wrapping_sub(read);
        self.inner
            .read
            .store(read.wrapping_add(stale), Ordering::Release);
        stale
    }
}

unsafe fn copy_into_ring(inner: &Inner, start: usize, input: &[f32]) {
    let mask = inner.capacity - 1;
    for (offset, &sample) in input.iter().enumerate() {
        let index = (start + offset) & mask;
        unsafe {
            *inner.data[index].get() = sample;
        }
    }
}

unsafe fn copy_from_ring(inner: &Inner, start: usize, output: &mut [f32]) {
    let mask = inner.capacity - 1;
    for (offset, sample) in output.iter_mut().enumerate() {
        let index = (start + offset) & mask;
        unsafe {
            *sample = *inner.data[index].get();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_and_pop_preserves_order() {
        let (mut producer, mut consumer) = AudioRing::new(8).split();
        assert_eq!(producer.push_slice(&[1.0, 2.0, 3.0]), 3);

        let mut out = [0.0; 3];
        assert_eq!(consumer.pop_into(&mut out), 3);
        assert_eq!(out, [1.0, 2.0, 3.0]);
    }

    #[test]
    fn wraps_around() {
        let (mut producer, mut consumer) = AudioRing::new(4).split();
        assert_eq!(producer.push_slice(&[1.0, 2.0, 3.0, 4.0]), 4);

        let mut out = [0.0; 3];
        assert_eq!(consumer.pop_into(&mut out), 3);
        assert_eq!(out, [1.0, 2.0, 3.0]);

        assert_eq!(producer.push_slice(&[5.0, 6.0, 7.0]), 3);
        let mut rest = [0.0; 4];
        assert_eq!(consumer.pop_into(&mut rest), 4);
        assert_eq!(rest, [4.0, 5.0, 6.0, 7.0]);
    }

    #[test]
    fn does_not_overwrite_unread_samples() {
        let (mut producer, mut consumer) = AudioRing::new(4).split();
        assert_eq!(producer.push_slice(&[1.0, 2.0, 3.0, 4.0, 5.0]), 4);
        assert_eq!(producer.push_slice(&[6.0]), 0);

        let mut out = [0.0; 4];
        assert_eq!(consumer.pop_into(&mut out), 4);
        assert_eq!(out, [1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn discard_before_keeps_audio_pushed_after_marker() {
        // 模拟 seek/play 竞态：清空标记之后渲染器已推入新音频，
        // discard_before 必须保留新音频、只丢弃旧内容。
        let (mut producer, mut consumer) = AudioRing::new(8).split();
        assert_eq!(producer.push_slice(&[1.0, 2.0, 3.0]), 3); // 旧音频（seek 前）
        let marker = producer.write_position(); // 清空瞬间
        assert_eq!(producer.push_slice(&[4.0, 5.0]), 2); // 竞态窗口内推入的新音频

        consumer.discard_before(marker);

        let mut out = [0.0; 4];
        assert_eq!(consumer.pop_into(&mut out), 2);
        assert_eq!(&out[..2], &[4.0, 5.0]);
    }

    #[test]
    fn discard_before_without_new_audio_empties_ring() {
        // 清空后还没来得及推入新音频（模型加载慢的路径）：全部丢弃。
        let (mut producer, mut consumer) = AudioRing::new(8).split();
        assert_eq!(producer.push_slice(&[1.0, 2.0, 3.0]), 3);
        let marker = producer.write_position();

        consumer.discard_before(marker);

        let mut out = [0.0; 3];
        assert_eq!(consumer.pop_into(&mut out), 0);
        assert_eq!(producer.push_slice(&[6.0]), 1);
        assert_eq!(consumer.pop_into(&mut out[..1]), 1);
        assert_eq!(out[0], 6.0);
    }

    #[test]
    fn discard_before_handles_wrap_around() {
        let (mut producer, mut consumer) = AudioRing::new(4).split();
        assert_eq!(producer.push_slice(&[1.0, 2.0, 3.0, 4.0]), 4);
        let mut out = [0.0; 3];
        assert_eq!(consumer.pop_into(&mut out), 3); // read=3，剩 [4.0]
        let marker = producer.write_position(); // write=4
        assert_eq!(producer.push_slice(&[5.0, 6.0, 7.0]), 3); // write=7，绕回

        consumer.discard_before(marker);

        assert_eq!(consumer.pop_into(&mut out), 3);
        assert_eq!(&out, &[5.0, 6.0, 7.0]);
    }

    /// 清空之前：marker=0，预缓冲计数等价于物理未消费数量。
    #[test]
    fn unconsumed_after_without_clear_counts_buffered() {
        let (mut producer, _consumer) = AudioRing::new(8).split();
        assert_eq!(producer.push_slice(&[1.0, 2.0, 3.0]), 3);
        assert_eq!(producer.unconsumed_after(0), 3);
    }

    /// 清空之后：旧音频仍物理占用 ring，但不能计入预缓冲；free_space 不受影响。
    #[test]
    fn unconsumed_after_ignores_stale_audio_before_marker() {
        let (mut producer, _consumer) = AudioRing::new(8).split();
        assert_eq!(producer.push_slice(&[1.0, 2.0, 3.0]), 3); // 旧音频
        let marker = producer.write_position(); // 清空边界 = 3
        assert_eq!(producer.push_slice(&[4.0, 5.0]), 2); // 边界后推入的新音频

        assert_eq!(producer.len(), 5);
        // 只有边界之后的 2 个样本属于新播放位置。
        assert_eq!(producer.unconsumed_after(marker), 2);
        // free_space 必须仍按物理占用（8 - 5）。
        assert_eq!(producer.free_space(), 3);
    }

    /// 部分消费越过边界后，剩余未消费样本全部是新音频。
    #[test]
    fn unconsumed_after_handles_partial_consumption_across_marker() {
        let (mut producer, mut consumer) = AudioRing::new(8).split();
        assert_eq!(producer.push_slice(&[1.0, 2.0, 3.0, 4.0]), 4); // 旧音频
        let marker = producer.write_position(); // = 4
        assert_eq!(producer.push_slice(&[5.0, 6.0, 7.0]), 3); // 新音频，write=7

        // 消费者读掉 5 个（含越过边界的 1 个新样本）：read=5 > marker=4。
        let mut out = [0.0; 5];
        assert_eq!(consumer.pop_into(&mut out), 5);
        assert_eq!(&out, &[1.0, 2.0, 3.0, 4.0, 5.0]);

        // 边界后共 3 个新样本，已消费 1 个，剩余 2 个。
        assert_eq!(producer.len(), 2);
        assert_eq!(producer.unconsumed_after(marker), 2);

        let mut rest = [0.0; 2];
        assert_eq!(consumer.pop_into(&mut rest), 2);
        assert_eq!(&rest, &[6.0, 7.0]);
        assert_eq!(producer.unconsumed_after(marker), 0);
    }

    /// 连续重定位（ack 之前再次 seek）：每个边界只统计自己之后的音频。
    #[test]
    fn unconsumed_after_tracks_latest_marker_across_relocations() {
        let (mut producer, mut consumer) = AudioRing::new(8).split();
        assert_eq!(producer.push_slice(&[1.0, 2.0, 3.0]), 3);
        let first = producer.write_position(); // = 3
        assert_eq!(producer.push_slice(&[4.0, 5.0]), 2); // 第一次清空后推入，write=5
        assert_eq!(producer.unconsumed_after(first), 2);

        // 第二次重定位发生在 ack 之前：再次记录边界。
        let second = producer.write_position(); // = 5
        assert_eq!(producer.push_slice(&[6.0, 7.0]), 2); // write=7

        // 旧边界仍包含第一次 seek 后的音频；最新边界只算最后一次之后的。
        assert_eq!(producer.unconsumed_after(first), 4);
        assert_eq!(producer.unconsumed_after(second), 2);

        // ack 最新边界：丢弃 second 之前的内容，保留最新音频。
        consumer.discard_before(second);
        assert_eq!(producer.unconsumed_after(second), 2);
        let mut out = [0.0; 2];
        assert_eq!(consumer.pop_into(&mut out), 2);
        assert_eq!(&out, &[6.0, 7.0]);
        assert_eq!(producer.unconsumed_after(second), 0);
    }
}
