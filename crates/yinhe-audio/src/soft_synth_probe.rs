//! 软音源时序诊断探针（仅基准/受控测量启用；生产路径为 `None`，无额外开销）。
//!
//! 记录三段链路的时间证据：
//! - CoreMIDI 回调收到的原始时间戳与映射后的 `Instant`；
//! - 调度器映射出的目标输出帧与最终块内调度帧（含迟到帧数）；
//! - 渲染线程实际输出的 PCM 块与每块渲染耗时/ring 预渲染深度。

use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::midi_message::MidiInputMessage;

/// 一条到达记录（CoreMIDI 回调线程写入）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimingArrivalRecord {
    /// midir/CoreMIDI 原始时间戳（微秒，主机时钟域）。
    pub raw_timestamp_us: u64,
    /// 映射到 `Instant` 后相对探针创建时刻的纳秒数。
    pub at_ns: i64,
    pub kind: u8,
    pub channel: u8,
    pub key: u8,
    pub value: i16,
}

/// 一条调度记录（渲染线程写入）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimingScheduleRecord {
    pub at_ns: i64,
    /// 输入时间映射到的输出时间轴绝对帧（未平移前）。
    pub requested_frame: i64,
    /// 最终送入合成器的输出时间轴绝对帧（块起点 + 块内偏移）。
    pub scheduled_frame: i64,
    /// `requested_frame` 早于本块起点的帧数（0 = 未迟到）。
    pub late_frames: u64,
    pub kind: u8,
    pub channel: u8,
    pub key: u8,
    pub value: i16,
}

/// 一个渲染输出 PCM 块（交错立体声、最终输出）。
#[derive(Clone, Debug, PartialEq)]
pub struct TimingPcmBlock {
    pub frame_start: u64,
    pub frames: u32,
    pub samples: Vec<f32>,
}

/// 一个渲染块的工作量/预渲染深度记录。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimingRenderRecord {
    pub block_frame: u64,
    pub frames: u32,
    pub render_ns: u64,
    pub occupied_frames: u32,
    pub headroom: f32,
}

#[derive(Default)]
struct ProbeData {
    arrivals: Vec<TimingArrivalRecord>,
    schedules: Vec<TimingScheduleRecord>,
    pcm_blocks: Vec<TimingPcmBlock>,
    render_blocks: Vec<TimingRenderRecord>,
}

struct ProbeInner {
    epoch: Instant,
    data: Mutex<ProbeData>,
}

/// 可克隆的时序探针句柄（克隆共享同一份记录）。
#[derive(Clone)]
pub struct SoftSynthTimingProbe {
    inner: Arc<ProbeInner>,
}

impl Default for SoftSynthTimingProbe {
    fn default() -> Self {
        Self::new()
    }
}

impl SoftSynthTimingProbe {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(ProbeInner {
                epoch: Instant::now(),
                data: Mutex::new(ProbeData::default()),
            }),
        }
    }

    pub(crate) fn record_arrival(
        &self,
        raw_timestamp_us: u64,
        at: Instant,
        message: MidiInputMessage,
    ) {
        let (kind, channel, key, value) = message_fields(message);
        let record = TimingArrivalRecord {
            raw_timestamp_us,
            at_ns: self.ns_since(at),
            kind,
            channel,
            key,
            value,
        };
        self.inner
            .data
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .arrivals
            .push(record);
    }

    pub(crate) fn record_schedule(
        &self,
        at: Instant,
        requested_frame: i64,
        scheduled_frame: i64,
        late_frames: u64,
        message: MidiInputMessage,
    ) {
        let (kind, channel, key, value) = message_fields(message);
        let record = TimingScheduleRecord {
            at_ns: self.ns_since(at),
            requested_frame,
            scheduled_frame,
            late_frames,
            kind,
            channel,
            key,
            value,
        };
        self.inner
            .data
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .schedules
            .push(record);
    }

    pub(crate) fn record_pcm(&self, frame_start: u64, interleaved: &[f32]) {
        let record = TimingPcmBlock {
            frame_start,
            frames: (interleaved.len() / 2) as u32,
            samples: interleaved.to_vec(),
        };
        self.inner
            .data
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pcm_blocks
            .push(record);
    }

    pub(crate) fn record_render(
        &self,
        block_frame: u64,
        frames: u32,
        occupied_frames: u32,
        headroom: f32,
        render_ns: u64,
    ) {
        let record = TimingRenderRecord {
            block_frame,
            frames,
            render_ns,
            occupied_frames,
            headroom,
        };
        self.inner
            .data
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .render_blocks
            .push(record);
    }

    /// 取走全部到达记录。
    pub fn arrivals(&self) -> Vec<TimingArrivalRecord> {
        self.inner
            .data
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .arrivals
            .clone()
    }

    /// 取走全部调度记录。
    pub fn schedules(&self) -> Vec<TimingScheduleRecord> {
        self.inner
            .data
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .schedules
            .clone()
    }

    /// 取走全部输出 PCM 块。
    pub fn pcm_blocks(&self) -> Vec<TimingPcmBlock> {
        self.inner
            .data
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pcm_blocks
            .clone()
    }

    /// 取走全部渲染块记录。
    pub fn render_blocks(&self) -> Vec<TimingRenderRecord> {
        self.inner
            .data
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .render_blocks
            .clone()
    }

    /// 清空全部记录（保留 epoch）。
    pub fn clear(&self) {
        let mut data = self.inner.data.lock().unwrap_or_else(|e| e.into_inner());
        data.arrivals.clear();
        data.schedules.clear();
        data.pcm_blocks.clear();
        data.render_blocks.clear();
    }

    fn ns_since(&self, t: Instant) -> i64 {
        if t >= self.inner.epoch {
            t.duration_since(self.inner.epoch)
                .as_nanos()
                .min(i64::MAX as u128) as i64
        } else {
            -(self
                .inner
                .epoch
                .duration_since(t)
                .as_nanos()
                .min(i64::MAX as u128) as i64)
        }
    }
}

fn message_fields(msg: MidiInputMessage) -> (u8, u8, u8, i16) {
    match msg {
        MidiInputMessage::NoteOn {
            channel,
            key,
            velocity,
        } => (1, channel, key, i16::from(velocity)),
        MidiInputMessage::NoteOff { channel, key } => (2, channel, key, 0),
        MidiInputMessage::ControlChange {
            channel,
            controller,
            value,
        } => (3, channel, controller, i16::from(value)),
        MidiInputMessage::ProgramChange { channel, program } => (4, channel, program, 0),
        MidiInputMessage::ChannelPressure { channel, value } => (5, channel, 0, i16::from(value)),
        MidiInputMessage::PolyphonicPressure {
            channel,
            key,
            value,
        } => (6, channel, key, i16::from(value)),
        MidiInputMessage::PitchBend { channel, value } => {
            (7, channel, 0, (value.min(i16::MAX as u16)) as i16)
        }
    }
}
