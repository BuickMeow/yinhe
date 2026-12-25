//! 实时 MIDI 时间轴：主机时钟 ↔ 音频输出采样帧的连续映射与事件调度。
//!
//! 设计要点：
//! - **输出时间轴**以输出回调实际播放的帧号为准（单调递增，从流启动起算），
//!   回调把设备给出的 playback 时间戳发布为锚点 `(instant, frame)`。
//!   渲染线程按 ring 中的预渲染余量推算下一个待渲染块在输出时间轴上的起始帧，
//!   并把 `LiveBlockClock` 交给引擎。
//! - **事件映射**：事件时间戳先经锚点换算成输出帧；落在当前块之前的算迟到
//!   （整批平移保留批内相对间隔并记录迟到指标），落在当前块内的按帧偏移调度，
//!   落在块末尾之后的留在 pending 等后续块（绝不夹到当前块尾）。
//! - **锚点持久**：锚点由输出回调持续推进，不是每批 drain 用最早事件重建；
//!   设备重启/采样率变化时新建引擎（或 [`LiveEventScheduler::set_sample_rate`]）
//!   会重新建立映射。
//! - 调度结果以 `(offset_frames, message)` 交给内置实时合成器与插件路径，
//!   通道 DSP 的 CC7/10/11 使用同一份 offset，保证三者规则一致。

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::MidiInputMessage;
use crate::live_queue::TimedLiveMidiMessage;

/// 输出设备时钟锚点：墙钟 `instant` 对应输出时间轴帧 `frame`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OutputClockAnchor {
    pub instant: Instant,
    pub frame: u64,
    pub sample_rate: u32,
}

impl OutputClockAnchor {
    /// 把主机墙钟时刻换算为输出时间轴帧（可为负：早于锚点对应的时间）。
    pub(crate) fn frame_at(&self, at: Instant) -> i64 {
        let nanos = if at >= self.instant {
            let d = at.saturating_duration_since(self.instant);
            d.as_nanos() as i128
        } else {
            let d = self.instant.saturating_duration_since(at);
            -(d.as_nanos() as i128)
        };
        let scaled = nanos * i128::from(self.sample_rate.max(1));
        // 四舍五入（远离零），避免 f64 在长会话中的精度损失。
        let rounded = if scaled >= 0 {
            (scaled + 500_000_000) / 1_000_000_000
        } else {
            (scaled - 500_000_000) / 1_000_000_000
        };
        self.frame as i64 + rounded as i64
    }
}

/// 渲染线程交给引擎的块时钟：当前块在输出时间轴上的起始帧与锚点。
///
/// `frames` 为本块长度；调用方保证同一输出流内 `block_frame` 单调递增。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveBlockClock {
    pub anchor: OutputClockAnchor,
    pub block_frame: u64,
    pub frames: u32,
}

/// 调度器产出的单条事件：块内偏移（帧）+ 消息。
#[derive(Clone, Copy, Debug)]
pub(crate) struct LiveDueMessage {
    pub offset_frames: usize,
    pub message: MidiInputMessage,
}

/// 实时 MIDI 调度统计（供基准/诊断读取）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiveScheduleStats {
    /// 已调度事件数（含迟到、同刻）。
    pub scheduled_events: u64,
    /// 时间戳早于当前块播放起点的迟到事件数。
    pub late_events: u64,
    /// 迟到事件累计迟到帧数（相对块起点）。
    pub late_total_frames: u64,
    /// 单条事件最大迟到帧数。
    pub late_max_frames: u64,
    /// pending 队列峰值事件数（含等待后续块的未来事件）。
    pub pending_peak: usize,
    /// 最近一次渲染块调度时的 pending 事件数。
    pub pending_now: usize,
}

#[derive(Clone, Copy, Debug)]
struct PendingEvent {
    at: Instant,
    seq: u64,
    message: MidiInputMessage,
    /// 已映射/平移后的绝对输出帧；`None` 表示等待首次映射。
    target_frame: Option<i64>,
}

impl PendingEvent {
    fn sort_key(&self) -> (i64, u64) {
        (self.target_frame.unwrap_or(i64::MAX), self.seq)
    }
}

/// 实时 MIDI 事件调度器（单线程，渲染线程持有）。
pub(crate) struct LiveEventScheduler {
    sample_rate: u32,
    next_seq: u64,
    pending: Vec<PendingEvent>,
    sorted: bool,
    /// 最近一次块调度使用的锚点（供入队时立即映射，保证顺序）。
    last_anchor: Option<OutputClockAnchor>,
    /// 无外部块时钟时的持久回退锚点（引擎单测/无设备路径）。
    fallback_anchor: Option<OutputClockAnchor>,
    fallback_next_frame: u64,
    stats: LiveScheduleStats,
}

impl Default for LiveEventScheduler {
    fn default() -> Self {
        Self::new(48_000)
    }
}

impl LiveEventScheduler {
    pub(crate) fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(1),
            next_seq: 0,
            pending: Vec::new(),
            sorted: true,
            last_anchor: None,
            fallback_anchor: None,
            fallback_next_frame: 0,
            stats: LiveScheduleStats::default(),
        }
    }

    /// 采样率变化：按新采样率重新建立时间映射（清空锚点并让 pending 重新映射）。
    pub(crate) fn set_sample_rate(&mut self, sample_rate: u32) {
        let sample_rate = sample_rate.max(1);
        if self.sample_rate == sample_rate {
            return;
        }
        self.sample_rate = sample_rate;
        self.last_anchor = None;
        self.fallback_anchor = None;
        for ev in &mut self.pending {
            ev.target_frame = None;
        }
        self.sorted = self.pending.len() <= 1;
    }

    pub(crate) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(crate) fn stats(&self) -> LiveScheduleStats {
        self.stats
    }

    /// 丢弃全部待调度事件并重建时间基准（切目标 / panic / 溢出 / 引擎重建）。
    pub(crate) fn clear(&mut self) {
        self.pending.clear();
        self.sorted = true;
        self.last_anchor = None;
        self.fallback_anchor = None;
        self.fallback_next_frame = 0;
    }

    /// 按到达顺序入队；事件的目标帧在调度时按当时的锚点映射。
    pub(crate) fn push(&mut self, msg: TimedLiveMidiMessage) {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        let target_frame = self.last_anchor.map(|a| a.frame_at(msg.at));
        let ev = PendingEvent {
            at: msg.at,
            seq,
            message: msg.message,
            target_frame,
        };
        if self.sorted
            && let Some(last) = self.pending.last()
        {
            let ordered = match (last.target_frame, ev.target_frame) {
                (Some(last_frame), Some(cur_frame)) => (cur_frame, seq) >= (last_frame, last.seq),
                // 尚未映射目标时按到达顺序（seq 单调递增）。
                _ => msg.at >= last.at,
            };
            if !ordered {
                self.sorted = false;
            }
        }
        self.pending.push(ev);
        self.stats.pending_peak = self.stats.pending_peak.max(self.pending.len());
    }

    /// 调度一个渲染块：返回到期事件的块内偏移（写入 `out`，按偏移/原始顺序升序）。
    ///
    /// - 未来事件保留在 pending，不会夹到当前块尾；
    /// - 迟到事件整批平移使最早一条落在块首（保留批内相对时间），并记录迟到指标；
    /// - 同一时间戳/同一目标帧按原始入队顺序输出。
    pub(crate) fn schedule_block(
        &mut self,
        clock: Option<LiveBlockClock>,
        frames: usize,
        out: &mut Vec<LiveDueMessage>,
    ) {
        out.clear();
        if frames == 0 {
            return;
        }
        let (anchor, block_frame) = match clock {
            Some(c) => {
                self.last_anchor = Some(c.anchor);
                (c.anchor, c.block_frame)
            }
            None => {
                let anchor = match self.fallback_anchor {
                    Some(a) => a,
                    None => {
                        let a = OutputClockAnchor {
                            instant: Instant::now(),
                            frame: 0,
                            sample_rate: self.sample_rate,
                        };
                        self.fallback_anchor = Some(a);
                        a
                    }
                };
                let block_frame = self.fallback_next_frame;
                self.fallback_next_frame = self.fallback_next_frame.saturating_add(frames as u64);
                self.last_anchor = Some(anchor);
                (anchor, block_frame)
            }
        };
        if self.pending.is_empty() {
            self.stats.pending_now = 0;
            return;
        }
        debug_assert_eq!(anchor.sample_rate, self.sample_rate);

        // 首次映射（入队早于第一次块调度 / 采样率变化 / 迟到平移后重映射）。
        let mut offset_check = false;
        for ev in &mut self.pending {
            if ev.target_frame.is_none() {
                ev.target_frame = Some(anchor.frame_at(ev.at));
                offset_check = true;
            }
        }
        if offset_check || !self.sorted {
            self.pending.sort_by_key(PendingEvent::sort_key);
            self.sorted = true;
        }

        let block_end = block_frame as i64 + frames as i64;

        // 统计到期前缀（target < block_end）。
        let mut due_len = 0usize;
        while due_len < self.pending.len()
            && self.pending[due_len].target_frame.unwrap_or(i64::MAX) < block_end
        {
            due_len += 1;
        }
        if due_len == 0 {
            self.stats.pending_now = self.pending.len();
            return;
        }

        // 迟到事件：把整个到期批次平移，使最早一条落在块首（保留批内相对间隔）。
        let first_target = self.pending[0].target_frame.unwrap_or(i64::MAX);
        if first_target < block_frame as i64 {
            let shift = block_frame as i64 - first_target;
            for ev in &mut self.pending[..due_len] {
                let target = ev.target_frame.unwrap_or(i64::MAX);
                if target < block_frame as i64 {
                    let late = (block_frame as i64 - target) as u64;
                    self.stats.late_events = self.stats.late_events.saturating_add(1);
                    self.stats.late_total_frames =
                        self.stats.late_total_frames.saturating_add(late);
                    self.stats.late_max_frames = self.stats.late_max_frames.max(late);
                }
                ev.target_frame = Some(target.saturating_add(shift));
            }
            // 平移后可能有事件越过 block_end，留待后续块；剩余序列可能不再有序。
            let mut spill = false;
            for ev in &self.pending[..due_len] {
                if ev.target_frame.unwrap_or(i64::MAX) >= block_end {
                    spill = true;
                    break;
                }
            }
            if spill {
                self.sorted = false;
            }
        }

        // 取平移后仍在本块内的前缀。
        let mut take = 0usize;
        while take < self.pending.len()
            && self.pending[take].target_frame.unwrap_or(i64::MAX) < block_end
        {
            take += 1;
        }
        for ev in self.pending.drain(..take) {
            let target = ev.target_frame.unwrap_or(block_end);
            let offset = (target - block_frame as i64).clamp(0, frames as i64 - 1) as usize;
            out.push(LiveDueMessage {
                offset_frames: offset,
                message: ev.message,
            });
            self.stats.scheduled_events = self.stats.scheduled_events.saturating_add(1);
        }
        if !self.sorted && self.pending.len() > 1 {
            self.pending.sort_by_key(PendingEvent::sort_key);
            self.sorted = true;
        }
        self.stats.pending_now = self.pending.len();
    }
}

/// 输出回调 → 渲染线程共享的实时输出时钟（无锁：seqlock + 原子计数）。
pub(crate) struct LiveOutputClockShared {
    epoch: Instant,
    sample_rate: u32,
    /// seqlock 序号：偶数有效，奇数写入中。
    seq: AtomicU64,
    anchor_wall_ns: AtomicU64,
    anchor_frame: AtomicU64,
    /// 输出回调因 ring 缺音频补零的累计帧数（输出时间轴仍前进）。
    underrun_frames: AtomicU64,
    /// seek/reload 清空 ring 时丢弃的累计帧数（这些帧不会被播放）。
    discarded_frames: AtomicU64,
}

impl LiveOutputClockShared {
    pub(crate) fn new(sample_rate: u32) -> Arc<Self> {
        Arc::new(Self {
            epoch: Instant::now(),
            sample_rate: sample_rate.max(1),
            seq: AtomicU64::new(0),
            anchor_wall_ns: AtomicU64::new(0),
            anchor_frame: AtomicU64::new(0),
            underrun_frames: AtomicU64::new(0),
            discarded_frames: AtomicU64::new(0),
        })
    }

    pub(crate) fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// 输出回调每块调用：`playback` 为该块首帧预计被设备播放的时刻，
    /// `frame` 为该块首帧在输出时间轴上的帧号。
    pub(crate) fn publish_anchor(&self, playback: Instant, frame: u64) {
        let ns = playback
            .saturating_duration_since(self.epoch)
            .as_nanos()
            .min(u128::from(u64::MAX)) as u64;
        let seq = self.seq.load(Ordering::Relaxed);
        self.seq.store(seq + 1, Ordering::Release);
        self.anchor_wall_ns.store(ns, Ordering::Relaxed);
        self.anchor_frame.store(frame, Ordering::Relaxed);
        self.seq.store(seq + 2, Ordering::Release);
    }

    pub(crate) fn read_anchor(&self) -> Option<OutputClockAnchor> {
        for _ in 0..8 {
            let s1 = self.seq.load(Ordering::Acquire);
            if s1 & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let ns = self.anchor_wall_ns.load(Ordering::Relaxed);
            let frame = self.anchor_frame.load(Ordering::Relaxed);
            std::sync::atomic::fence(Ordering::Acquire);
            let s2 = self.seq.load(Ordering::Acquire);
            if s1 == s2 {
                return Some(OutputClockAnchor {
                    instant: self.epoch + Duration::from_nanos(ns),
                    frame,
                    sample_rate: self.sample_rate,
                });
            }
        }
        None
    }

    pub(crate) fn add_underrun_frames(&self, frames: u64) {
        self.underrun_frames.fetch_add(frames, Ordering::Relaxed);
    }

    pub(crate) fn add_discarded_frames(&self, frames: u64) {
        self.discarded_frames.fetch_add(frames, Ordering::Relaxed);
    }

    pub(crate) fn underrun_frames(&self) -> u64 {
        self.underrun_frames.load(Ordering::Relaxed)
    }

    pub(crate) fn discarded_frames(&self) -> u64 {
        self.discarded_frames.load(Ordering::Relaxed)
    }
}

/// 渲染线程侧的块时钟推进器：把输出回调锚点 + 预渲染 ring 余量换算成每块的输出帧区间。
pub(crate) struct LiveClockProducer {
    shared: Arc<LiveOutputClockShared>,
    sample_rate: u32,
    next_frame: u64,
    applied_underrun: u64,
    applied_discard: u64,
    cached_anchor: Option<OutputClockAnchor>,
}

impl LiveClockProducer {
    pub(crate) fn new(shared: Arc<LiveOutputClockShared>) -> Self {
        let sample_rate = shared.sample_rate();
        Self {
            shared,
            sample_rate,
            next_frame: 0,
            applied_underrun: 0,
            applied_discard: 0,
            cached_anchor: None,
        }
    }

    /// 为一个即将推入 ring 的输出块分配输出帧区间并返回块时钟。
    pub(crate) fn begin_block(&mut self, frames: usize) -> LiveBlockClock {
        let underrun = self.shared.underrun_frames();
        let discard = self.shared.discarded_frames();
        let du = underrun.saturating_sub(self.applied_underrun);
        let dd = discard.saturating_sub(self.applied_discard);
        self.applied_underrun = underrun;
        self.applied_discard = discard;
        self.next_frame = self.next_frame.saturating_add(du).saturating_sub(dd);

        let anchor = self
            .shared
            .read_anchor()
            .or(self.cached_anchor)
            .unwrap_or_else(|| OutputClockAnchor {
                instant: Instant::now(),
                frame: self.next_frame,
                sample_rate: self.sample_rate,
            });
        self.cached_anchor = Some(anchor);
        let block_frame = self.next_frame;
        self.next_frame = self.next_frame.saturating_add(frames as u64);
        LiveBlockClock {
            anchor,
            block_frame,
            frames: frames as u32,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn anchor(instant: Instant, frame: u64, sr: u32) -> OutputClockAnchor {
        OutputClockAnchor {
            instant,
            frame,
            sample_rate: sr,
        }
    }

    fn note_on(channel: u8, key: u8, velocity: u8) -> MidiInputMessage {
        MidiInputMessage::NoteOn {
            channel,
            key,
            velocity,
        }
    }

    fn note_off(channel: u8, key: u8) -> MidiInputMessage {
        MidiInputMessage::NoteOff { channel, key }
    }

    fn timed(at: Instant, message: MidiInputMessage) -> TimedLiveMidiMessage {
        TimedLiveMidiMessage { at, message }
    }

    fn clock(base: Instant, block_frame: u64, frames: u32) -> LiveBlockClock {
        LiveBlockClock {
            anchor: anchor(base, block_frame, 48_000),
            block_frame,
            frames,
        }
    }

    #[test]
    fn single_event_maps_to_continuous_offset() {
        let base = Instant::now();
        let mut s = LiveEventScheduler::new(48_000);
        // 事件在块播放窗口开始后 4ms（192 帧 @48k）。
        s.push(timed(base + Duration::from_millis(4), note_on(0, 60, 100)));
        let mut out = Vec::new();
        s.schedule_block(Some(clock(base, 0, 256)), 256, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].offset_frames, 192);
        assert_eq!(s.stats().late_events, 0);
    }

    #[test]
    fn event_reanchors_continuously_not_per_drain() {
        let base = Instant::now();
        let mut s = LiveEventScheduler::new(48_000);
        // 块 0：0ms 起，块长 256（5.333ms）。事件在 4ms。
        s.push(timed(base + Duration::from_millis(4), note_on(0, 60, 100)));
        let mut out = Vec::new();
        s.schedule_block(Some(clock(base, 0, 256)), 256, &mut out);
        assert_eq!(out[0].offset_frames, 192);

        // 块 1：从 256 帧（5.333ms）开始。同一时间基准下，
        // 事件在 8ms → 块内偏移 8ms*48 - 256 = 128 帧。
        s.push(timed(base + Duration::from_millis(8), note_on(0, 64, 100)));
        s.schedule_block(Some(clock(base, 256, 256)), 256, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].offset_frames, 128);
    }

    #[test]
    fn future_events_stay_pending_instead_of_clamped_to_block_end() {
        let base = Instant::now();
        let mut s = LiveEventScheduler::new(48_000);
        // 块 0 窗口 0..256 帧（0..5.333ms）；事件在 8ms（384 帧）和 15ms（720 帧）。
        s.push(timed(base + Duration::from_millis(8), note_on(0, 60, 100)));
        s.push(timed(base + Duration::from_millis(15), note_off(0, 60)));
        let mut out = Vec::new();
        s.schedule_block(Some(clock(base, 0, 256)), 256, &mut out);
        assert!(out.is_empty(), "未来事件不得夹到当前块尾");
        assert!(s.has_pending());
        assert_eq!(s.stats().scheduled_events, 0);

        // 块 1（256..512）：8ms=384 帧 → 偏移 128。
        s.schedule_block(Some(clock(base, 256, 256)), 256, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].offset_frames, 128);
        assert!(s.has_pending());

        // 块 2（512..768）：15ms=720 帧 → 偏移 208，落在块尾附近而非被前面 clamp。
        s.schedule_block(Some(clock(base, 512, 256)), 256, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].offset_frames, 208);
        assert!(!s.has_pending());
    }

    #[test]
    fn late_events_play_asap_and_record_stats() {
        let base = Instant::now();
        let mut s = LiveEventScheduler::new(48_000);
        // 块播放窗口从 base 开始，事件时间早 2ms（96 帧）→ 迟到。
        s.push(timed(base - Duration::from_millis(2), note_on(0, 60, 100)));
        let mut out = Vec::new();
        s.schedule_block(Some(clock(base, 0, 256)), 256, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].offset_frames, 0, "迟到事件应立即落在块首");
        assert_eq!(s.stats().late_events, 1);
        assert_eq!(s.stats().late_max_frames, 96);
    }

    #[test]
    fn late_batch_preserves_relative_spacing() {
        let base = Instant::now();
        let mut s = LiveEventScheduler::new(48_000);
        // 迟到批次：-3ms 的 NoteOn 与 -2ms 的 NoteOff 保持 1ms 间隔。
        s.push(timed(base - Duration::from_millis(3), note_on(0, 60, 100)));
        s.push(timed(base - Duration::from_millis(2), note_off(0, 60)));
        let mut out = Vec::new();
        s.schedule_block(Some(clock(base, 0, 256)), 256, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].offset_frames, 0);
        assert_eq!(out[1].offset_frames, 48, "批内 1ms 间隔必须保留");
        assert_eq!(s.stats().late_events, 2);
        assert_eq!(s.stats().late_max_frames, 144);
    }

    #[test]
    fn same_timestamp_preserves_arrival_order() {
        let base = Instant::now();
        let mut s = LiveEventScheduler::new(48_000);
        let at = base + Duration::from_millis(1);
        s.push(timed(at, note_on(0, 60, 100)));
        s.push(timed(at, note_on(0, 60, 100)));
        s.push(timed(at, note_off(0, 60)));
        let mut out = Vec::new();
        s.schedule_block(Some(clock(base, 0, 256)), 256, &mut out);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].offset_frames, 48);
        assert_eq!(out[1].offset_frames, 48);
        assert_eq!(out[2].offset_frames, 48);
        assert!(matches!(out[0].message, MidiInputMessage::NoteOn { .. }));
        assert!(matches!(out[1].message, MidiInputMessage::NoteOn { .. }));
        assert!(matches!(out[2].message, MidiInputMessage::NoteOff { .. }));
    }

    #[test]
    fn sample_rate_change_rebuilds_mapping() {
        let base = Instant::now();
        let at = base + Duration::from_millis(4);
        let mut s44 = LiveEventScheduler::new(44_100);
        s44.push(timed(at, note_on(0, 60, 100)));
        let mut out = Vec::new();
        s44.schedule_block(
            Some(LiveBlockClock {
                anchor: anchor(base, 0, 44_100),
                block_frame: 0,
                frames: 256,
            }),
            256,
            &mut out,
        );
        // 4ms @44.1k = 176.4 → 176 帧。
        assert_eq!(out[0].offset_frames, 176);

        // 同一调度器切到 48k：旧锚点清除，重新按 48k 映射（192 帧）。
        s44.set_sample_rate(48_000);
        s44.push(timed(at, note_on(0, 64, 100)));
        s44.schedule_block(Some(clock(base, 0, 256)), 256, &mut out);
        assert_eq!(out[0].offset_frames, 192);
    }

    #[test]
    fn clock_producer_accounts_for_underrun_and_discard_frames() {
        let shared = LiveOutputClockShared::new(48_000);
        let base = Instant::now();
        shared.publish_anchor(base, 0);
        let mut p = LiveClockProducer::new(shared.clone());
        let b0 = p.begin_block(256);
        assert_eq!(b0.block_frame, 0);
        assert_eq!(b0.anchor.frame, 0);

        // 回调补了 512 帧静音：后续音频整体后移 512 输出帧。
        shared.add_underrun_frames(512);
        let b1 = p.begin_block(256);
        assert_eq!(b1.block_frame, 256 + 512);

        // 清空 ring 丢弃 256 帧：后续音频前移 256 输出帧。
        shared.add_discarded_frames(256);
        let b2 = p.begin_block(256);
        assert_eq!(b2.block_frame, 768 + 256 - 256);
    }

    #[test]
    fn late_batch_spilling_past_block_end_is_not_dropped_or_reordered() {
        let base = Instant::now();
        let mut s = LiveEventScheduler::new(48_000);
        // 迟到批：-4ms（NoteOn）到 0ms（NoteOff），块长 256 帧（5.333ms）：
        // 平移后 NoteOn@0，NoteOff@4ms=192 帧（落在块内）。
        // 再补一条 -4ms+6ms 间隔的事件会跨块：-4ms NoteOn, +2ms NoteOff。
        s.push(timed(base - Duration::from_millis(4), note_on(0, 60, 100)));
        s.push(timed(base + Duration::from_millis(2), note_off(0, 60)));
        let mut out = Vec::new();
        s.schedule_block(Some(clock(base, 0, 256)), 256, &mut out);
        // 平移 4ms：NoteOn@0，NoteOff@6ms=288 帧 → 超出块尾，保留到下一块。
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].offset_frames, 0);
        assert!(matches!(out[0].message, MidiInputMessage::NoteOn { .. }));
        // 下一块从 256 帧开始：288-256 = 32 帧偏移。
        s.schedule_block(Some(clock(base, 256, 256)), 256, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].offset_frames, 32);
        assert!(matches!(out[0].message, MidiInputMessage::NoteOff { .. }));
    }

    #[test]
    fn fallback_clock_is_persistent_across_blocks() {
        let mut s = LiveEventScheduler::new(48_000);
        let mut out = Vec::new();
        // 第一块建立回退锚点（base=now），后续块按帧推进而不是重新读取 now。
        s.schedule_block(None, 256, &mut out);
        let anchor = s.fallback_anchor.expect("fallback anchor");
        let second = s.fallback_next_frame;
        assert_eq!(second, 256);
        s.push(timed(
            anchor.instant + Duration::from_millis(4),
            note_on(0, 60, 100),
        ));
        s.schedule_block(None, 256, &mut out);
        assert_eq!(out.len(), 1);
        // 第二块覆盖 256..512 帧（5.333..10.666ms）；4ms 已经迟到 → 块首。
        assert_eq!(out[0].offset_frames, 0);
        assert_eq!(s.stats().late_events, 1);
    }
}
