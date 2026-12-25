//! 实时 MIDI 输入队列（CoreMIDI 回调 → 音频引擎渲染线程）。
//!
//! 与 UI 消费的 `MidiInputStream` 队列分离：MIDI 回调同时投递一份到这里，
//! 音频线程每块 drain；UI 掉帧/卡顿不会延迟或阻塞发声。

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use crate::MidiInputMessage;

/// 一条带接收时刻的实时 MIDI 消息（用于块内采样调度）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimedLiveMidiMessage {
    pub at: Instant,
    pub message: MidiInputMessage,
}

/// 实时 MIDI 队列运行统计（用于诊断/基准）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MidiLiveQueueStats {
    pub capacity: usize,
    /// 历史最高占用消息数。
    pub peak_occupancy: usize,
    /// 当前占用消息数（近似：入队/出队原子计数）。
    pub occupancy: usize,
    /// 因队列满累计丢弃的消息数。
    pub dropped_total: u64,
}

/// CoreMIDI 回调侧发送端（单生产者，无锁非阻塞）。
pub struct MidiLiveSender {
    producer: rtrb::Producer<TimedLiveMidiMessage>,
    dropped: Arc<AtomicU64>,
    dropped_total: Arc<AtomicU64>,
    peak: Arc<AtomicUsize>,
    capacity: usize,
}

/// 音频渲染线程消费端（单消费者）。
pub struct MidiLiveReceiver {
    consumer: rtrb::Consumer<TimedLiveMidiMessage>,
    dropped: Arc<AtomicU64>,
    dropped_total: Arc<AtomicU64>,
    peak: Arc<AtomicUsize>,
    capacity: usize,
}

/// 创建一对实时 MIDI 队列。容量同时决定可吸收的突发消息数。
pub fn midi_live_queue(capacity: usize) -> (MidiLiveSender, MidiLiveReceiver) {
    let capacity = capacity.max(1);
    let (producer, consumer) = rtrb::RingBuffer::new(capacity);
    let dropped = Arc::new(AtomicU64::new(0));
    let dropped_total = Arc::new(AtomicU64::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    (
        MidiLiveSender {
            producer,
            dropped: Arc::clone(&dropped),
            dropped_total: Arc::clone(&dropped_total),
            peak: Arc::clone(&peak),
            capacity,
        },
        MidiLiveReceiver {
            consumer,
            dropped,
            dropped_total,
            peak,
            capacity,
        },
    )
}

impl MidiLiveSender {
    /// 非阻塞入队；队列满时丢弃当前消息并累计 dropped（绝不阻塞 CoreMIDI 回调）。
    pub fn send(&mut self, message: TimedLiveMidiMessage) {
        if self.producer.push(message).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            self.dropped_total.fetch_add(1, Ordering::Relaxed);
        } else {
            // 占用数 = 容量 - 剩余可写槽位；由 ring 的 head/tail 精确推导（不额外维护计数）。
            let occupancy = self.capacity - self.producer.slots();
            self.peak.fetch_max(occupancy, Ordering::Relaxed);
        }
    }
}

impl MidiLiveReceiver {
    pub(crate) fn is_empty(&self) -> bool {
        self.consumer.is_empty()
    }

    pub(crate) fn drain_into(&mut self, out: &mut Vec<TimedLiveMidiMessage>) {
        let occupancy = self.consumer.slots();
        self.peak.fetch_max(occupancy, Ordering::Relaxed);
        while let Ok(msg) = self.consumer.pop() {
            out.push(msg);
        }
    }

    /// 取走自上次调用以来因队列满丢弃的消息数。
    pub(crate) fn take_dropped(&self) -> u64 {
        self.dropped.swap(0, Ordering::Relaxed)
    }

    /// 队列容量/峰值/累计丢弃/当前占用。
    pub fn stats(&self) -> MidiLiveQueueStats {
        MidiLiveQueueStats {
            capacity: self.capacity,
            peak_occupancy: self.peak.load(Ordering::Relaxed),
            occupancy: self.consumer.slots(),
            dropped_total: self.dropped_total.load(Ordering::Relaxed),
        }
    }
}
