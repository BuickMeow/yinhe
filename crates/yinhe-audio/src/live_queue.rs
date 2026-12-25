//! 实时 MIDI 输入队列（CoreMIDI 回调 → 音频引擎渲染线程）。
//!
//! 与 UI 消费的 `MidiInputStream` 队列分离：MIDI 回调同时投递一份到这里，
//! 音频线程每块 drain；UI 掉帧/卡顿不会延迟或阻塞发声。

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use crate::MidiInputMessage;

/// 一条带接收时刻的实时 MIDI 消息（用于块内采样调度）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimedLiveMidiMessage {
    pub at: Instant,
    pub message: MidiInputMessage,
}

/// CoreMIDI 回调侧发送端（单生产者，无锁非阻塞）。
pub struct MidiLiveSender {
    producer: rtrb::Producer<TimedLiveMidiMessage>,
    dropped: Arc<AtomicU64>,
}

/// 音频渲染线程消费端（单消费者）。
pub struct MidiLiveReceiver {
    consumer: rtrb::Consumer<TimedLiveMidiMessage>,
    dropped: Arc<AtomicU64>,
}

/// 创建一对实时 MIDI 队列。容量同时决定可吸收的突发消息数。
pub fn midi_live_queue(capacity: usize) -> (MidiLiveSender, MidiLiveReceiver) {
    let (producer, consumer) = rtrb::RingBuffer::new(capacity.max(1));
    let dropped = Arc::new(AtomicU64::new(0));
    (
        MidiLiveSender {
            producer,
            dropped: Arc::clone(&dropped),
        },
        MidiLiveReceiver { consumer, dropped },
    )
}

impl MidiLiveSender {
    /// 非阻塞入队；队列满时丢弃当前消息并累计 dropped（绝不阻塞 CoreMIDI 回调）。
    pub fn send(&mut self, message: TimedLiveMidiMessage) {
        if self.producer.push(message).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl MidiLiveReceiver {
    pub(crate) fn is_empty(&self) -> bool {
        self.consumer.is_empty()
    }

    pub(crate) fn drain_into(&mut self, out: &mut Vec<TimedLiveMidiMessage>) {
        while let Ok(msg) = self.consumer.pop() {
            out.push(msg);
        }
    }

    /// 取走自上次调用以来因队列满丢弃的消息数。
    pub(crate) fn take_dropped(&self) -> u64 {
        self.dropped.swap(0, Ordering::Relaxed)
    }
}
