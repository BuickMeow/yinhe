//! 通用实时合成与独立软音源核心（与工程/插件解耦）。
//!
//! 拆分职责：
//! - [`LiveInputPipeline`]：输入队列 drain + 输出时间轴调度（未来事件保留、迟到批平移、
//!   溢出复位、队列/调度统计）。工程直通与独立软音源共用同一套时间语义。
//! - [`LiveSynthCore`]：`CpuSynth` + 16 个输入通道独立 DSP（CC7/10/11）+ 立体声混出；
//!   不依赖工程目标、混音台、插件或设备。
//! - [`LiveSynth`]：可独立运行的实时合成器（供基准/未来的 Yinhe Synth 服务使用），
//!   拥有输入管道、核心、可选的自适应复音预算；无工程状态下也能持续接收 MIDI。
//!
//! 工程直通（`midi_live.rs`）仍负责：目标轨道/通道、工程自动化初始 chase、
//! 插件目标透传、输出注入到目标混音通道。

use std::sync::Arc;
use std::time::{Duration, Instant};

use yinhe_mixer::ChannelBuffers;
use yinhe_synth::{ControlEvent, CpuSynth, KeyMapEntry, SynthEvent, VoiceStats};
use yinhe_types::SynthParams;

use crate::channel::{ChannelState, ChaseSkip};
use crate::channel_dsp::ChannelDspChain;
use crate::live_queue::{MidiLiveQueueStats, MidiLiveReceiver, TimedLiveMidiMessage};
use crate::live_timeline::{LiveBlockClock, LiveDueMessage, LiveEventScheduler, LiveScheduleStats};
use crate::soft_synth_probe::SoftSynthTimingProbe;
use crate::synth_events::to_backend_control_events;
use crate::voice_budget::AdaptiveVoiceBudget;

/// MIDI 1.0 单端口输入通道数（实时合成槽位）。
pub(crate) const LIVE_CHANNELS: usize = 16;

/// 喂给实时 MIDI 直通的通道消息（已解析、与具体设备层解耦）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidiInputMessage {
    NoteOn {
        channel: u8,
        key: u8,
        velocity: u8,
    },
    NoteOff {
        channel: u8,
        key: u8,
    },
    ControlChange {
        channel: u8,
        controller: u8,
        value: u8,
    },
    ProgramChange {
        channel: u8,
        program: u8,
    },
    ChannelPressure {
        channel: u8,
        value: u8,
    },
    PolyphonicPressure {
        channel: u8,
        key: u8,
        value: u8,
    },
    PitchBend {
        channel: u8,
        value: u16,
    },
}

/// 一次块输入轮询的结果。
pub(crate) enum LiveInputPoll {
    /// 尚未挂接输入队列。
    NoQueue,
    /// 队列溢出（已丢弃整批并清空调度器），调用方需 panic 复位合成器。
    Overflow,
    /// 已处理本块队列并完成调度（`out_due` 可能为空）。
    Scheduled,
}

/// 输入队列 + 连续时间轴调度（工程直通与独立软音源共用）。
pub(crate) struct LiveInputPipeline {
    queue_rx: Option<MidiLiveReceiver>,
    scheduler: LiveEventScheduler,
    block_clock: Option<LiveBlockClock>,
    drain_scratch: Vec<TimedLiveMidiMessage>,
    overflow_events: u64,
}

impl Default for LiveInputPipeline {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveInputPipeline {
    pub(crate) fn new() -> Self {
        Self {
            queue_rx: None,
            scheduler: LiveEventScheduler::default(),
            block_clock: None,
            drain_scratch: Vec::new(),
            overflow_events: 0,
        }
    }

    pub(crate) fn attach_queue(&mut self, rx: MidiLiveReceiver) {
        self.queue_rx = Some(rx);
        self.scheduler.clear();
        self.block_clock = None;
    }

    pub(crate) fn set_block_clock(&mut self, clock: LiveBlockClock) {
        self.block_clock = Some(clock);
    }

    pub(crate) fn set_timing_probe(&mut self, probe: Option<SoftSynthTimingProbe>) {
        self.scheduler.set_timing_probe(probe);
    }

    pub(crate) fn set_input_latency_frames(&mut self, frames: u32) {
        self.scheduler.set_input_latency_frames(frames);
    }

    /// 清空调度器与待处理时钟（切目标 / 模型来源变化 / panic 复位）。
    /// 不丢弃输入队列中尚未消费的消息。
    pub(crate) fn clear_pending(&mut self) {
        self.scheduler.clear();
        self.block_clock = None;
    }

    /// 丢弃当前队列中的积压消息并清空调度器（导出模式 / 无直通目标）。
    pub(crate) fn discard_queue_and_clear(&mut self) {
        if let Some(rx) = self.queue_rx.as_mut() {
            let mut scratch = std::mem::take(&mut self.drain_scratch);
            scratch.clear();
            rx.drain_into(&mut scratch);
            scratch.clear();
            self.drain_scratch = scratch;
        }
        self.scheduler.clear();
        self.block_clock = None;
    }

    pub(crate) fn needs_render(&self) -> bool {
        self.queue_rx.as_ref().is_some_and(|rx| !rx.is_empty()) || self.scheduler.has_pending()
    }

    pub(crate) fn overflow_events(&self) -> u64 {
        self.overflow_events
    }

    pub(crate) fn queue_stats(&self) -> Option<MidiLiveQueueStats> {
        self.queue_rx.as_ref().map(MidiLiveReceiver::stats)
    }

    /// 调度统计（含迟到/pending 峰值）。
    pub(crate) fn schedule_stats(&self) -> LiveScheduleStats {
        self.scheduler.stats()
    }

    /// 每个渲染块调用：drain 队列 → 交给调度器 → 产出本块到期事件（块内帧偏移）。
    ///
    /// 未来事件保留在调度器等待后续块；队列溢出时丢弃本批、清空调度器并返回
    /// [`LiveInputPoll::Overflow`]。
    pub(crate) fn poll_block(
        &mut self,
        sample_rate: u32,
        frames: usize,
        out_due: &mut Vec<LiveDueMessage>,
    ) -> LiveInputPoll {
        out_due.clear();
        let clock = self.block_clock.take();
        if let Some(clock) = clock {
            // 本块 drain 入队的新事件立即用当前块锚点映射，避免沿用上一块锚点。
            self.scheduler.set_current_anchor(clock.anchor);
        }
        self.scheduler.set_sample_rate(sample_rate);
        let Some(rx) = self.queue_rx.as_mut() else {
            self.scheduler.clear();
            return LiveInputPoll::NoQueue;
        };
        let dropped = rx.take_dropped();
        let mut scratch = std::mem::take(&mut self.drain_scratch);
        scratch.clear();
        rx.drain_into(&mut scratch);
        if dropped > 0 {
            self.overflow_events = self.overflow_events.saturating_add(1);
            self.scheduler.clear();
            scratch.clear();
            self.drain_scratch = scratch;
            return LiveInputPoll::Overflow;
        }
        if frames == 0 {
            scratch.clear();
            self.drain_scratch = scratch;
            return LiveInputPoll::Scheduled;
        }
        if !scratch.is_empty() || self.scheduler.has_pending() {
            for msg in scratch.drain(..) {
                self.scheduler.push(msg);
            }
            self.scheduler.schedule_block(clock, frames, out_due);
        }
        self.drain_scratch = scratch;
        LiveInputPoll::Scheduled
    }
}

/// 独立实时合成核心：CpuSynth + 16 通道 DSP。
pub(crate) struct LiveSynthCore {
    pub(crate) synth: CpuSynth,
    sample_rate: u32,
    buffers: Vec<ChannelBuffers>,
    dsp: Vec<ChannelDspChain>,
    pending: Vec<LiveDueMessage>,
    /// 复用缓冲：本块内各通道的 DSP CC 变化 `(dense_ch, frame_offset, cc, value)`。
    dsp_events: Vec<(usize, usize, u8, f32)>,
}

impl LiveSynthCore {
    pub(crate) fn new(
        sample_rate: u32,
        interpolation: u32,
        pool: Option<Arc<rayon::ThreadPool>>,
    ) -> Self {
        let mut synth = CpuSynth::new_with_pool(sample_rate, pool);
        synth.set_interpolation(interpolation);
        Self {
            synth,
            sample_rate,
            buffers: (0..LIVE_CHANNELS)
                .map(|_| ChannelBuffers {
                    left: Vec::new(),
                    right: Vec::new(),
                })
                .collect(),
            dsp: (0..LIVE_CHANNELS)
                .map(|_| ChannelDspChain::new(sample_rate))
                .collect(),
            pending: Vec::new(),
            dsp_events: Vec::new(),
        }
    }

    pub(crate) fn set_max_voices(&mut self, max: usize) {
        self.synth.set_max_voices(max);
    }

    pub(crate) fn set_key_voice_limit(&mut self, limit: Option<usize>) {
        self.synth.set_key_voice_limit(limit);
    }

    pub(crate) fn set_synth_params_all(&mut self, params: SynthParams) {
        for ch in 0..LIVE_CHANNELS as u32 {
            self.synth.set_synth_params(ch, params);
        }
    }

    /// 独立软音源：把音色库加载到 16 个实时通道（同一路径共享 key map Arc）。
    pub(crate) fn load_soundfonts(&mut self, paths: &[std::path::PathBuf]) -> Result<(), String> {
        let denses: Vec<u32> = (0..LIVE_CHANNELS as u32).collect();
        self.synth.load_dense_soundfonts_many(&denses, paths)
    }

    /// 用目标工程通道的 key map / 音源参数 / 目标位置自动化状态初始化。
    pub(crate) fn configure(
        &mut self,
        key_map: Option<Arc<Vec<KeyMapEntry>>>,
        params: SynthParams,
        state: &ChannelState,
        source_channel: u8,
        drum: bool,
    ) {
        let all: Vec<u32> = (0..LIVE_CHANNELS as u32).collect();
        // 第一次 seek 清掉旧状态；登记 key map 会写入 `<control>` 默认 CC；
        // 再 seek 一次按新默认值重建 16 个通道状态。
        self.synth.seek(0);
        self.synth
            .install_dense_key_map(&all, key_map.unwrap_or_else(|| Arc::new(Vec::new())));
        self.synth.seek(0);
        for ch in 0..LIVE_CHANNELS as u32 {
            self.synth.set_synth_params(ch, params);
        }

        let mut init = *state;
        // 实时直通从“无踏板”开始：物理踏板后续会显式发送 CC64。
        init.sanitize_for_preview();
        let mut events: Vec<ControlEvent> = Vec::new();
        for ev in init.events_to_send(source_channel as usize, &ChaseSkip::default()) {
            events.extend_from_slice(to_backend_control_events(&ev).as_slice());
        }
        if drum {
            // 与主引擎一致：鼓通道由 PercussionMode 锁定 bank=128。
            events.push(ControlEvent::PercussionMode(true));
        }
        for ch in 0..LIVE_CHANNELS {
            self.synth.apply_chase(ch as u32, &events);
        }

        self.pending.clear();
        self.dsp = (0..LIVE_CHANNELS)
            .map(|_| ChannelDspChain::new(self.sample_rate))
            .collect();
        for chain in &mut self.dsp {
            for &cc in yinhe_dsp::cc::DSP_CHANNEL_CCS {
                chain.apply_cc(cc, f32::from(init.dsp_cc_value(cc)));
            }
        }
    }

    /// 清空声部/通道/DSP 状态但保留已加载音色库（独立实例溢出复位用）。
    pub(crate) fn reset(&mut self) {
        self.synth.seek(0);
        self.pending.clear();
        for chain in &mut self.dsp {
            chain.reset();
        }
        self.dsp_events.clear();
    }

    pub(crate) fn push_block(&mut self, offset_frames: usize, message: MidiInputMessage) {
        self.pending.push(LiveDueMessage {
            offset_frames,
            message,
        });
    }

    pub(crate) fn push_event(&mut self, msg: MidiInputMessage) {
        self.push_block(0, msg);
    }

    pub(crate) fn needs_render(&self) -> bool {
        !self.pending.is_empty() || self.synth.voice_count() > 0 || self.synth.has_fx_tails()
    }

    pub(crate) fn voice_count(&self) -> usize {
        self.synth.voice_count()
    }

    pub(crate) fn voice_stats(&self) -> VoiceStats {
        self.synth.voice_stats()
    }

    /// 渲染一块：事件偏移由 [`LiveEventScheduler`] 按输出时间轴统一给出；
    /// CC7/10/11 在各自的帧偏移处切入通道 DSP；16 通道混音后**累加**到 `out_l/out_r`。
    pub(crate) fn render_mixed(
        &mut self,
        frames: usize,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) -> bool {
        if frames == 0 || !self.needs_render() {
            return false;
        }
        for b in &mut self.buffers {
            if b.left.len() < frames {
                b.left.resize(frames, 0.0);
                b.right.resize(frames, 0.0);
            }
        }
        let sample = self.synth.sample_position();
        let last_frame = frames - 1;
        // 调度器产出的 offset 单调不减；命令/测试注入的 0 偏移事件可能破坏顺序，
        // 仅在逆序时稳定排序（保留同偏移原始顺序），保证 send_event 要求 sample 单调。
        if self
            .pending
            .windows(2)
            .any(|w| w[1].offset_frames < w[0].offset_frames)
        {
            self.pending.sort_by_key(|e| e.offset_frames);
        }
        let Self {
            synth,
            buffers,
            dsp,
            pending,
            dsp_events,
            ..
        } = self;
        dsp_events.clear();
        for timed in pending.drain(..) {
            let offset = timed.offset_frames.min(last_frame);
            if let MidiInputMessage::ControlChange {
                channel,
                controller,
                value,
            } = timed.message
                && yinhe_dsp::cc::DSP_CHANNEL_CCS.contains(&controller)
            {
                dsp_events.push((
                    (channel & 0x0F) as usize,
                    offset,
                    controller,
                    f32::from(value),
                ));
            }
            send_message(synth, timed.message, sample + offset as u64);
        }
        synth.render_range(buffers, 0, frames);

        let n = frames.min(out_l.len()).min(out_r.len());
        for (ch, buf) in buffers.iter_mut().enumerate() {
            let m = frames.min(buf.left.len()).min(buf.right.len());
            if m > 0 {
                let chain = &mut dsp[ch];
                let mut cursor = 0usize;
                for &(ev_ch, off, cc, value) in dsp_events.iter() {
                    if ev_ch != ch {
                        continue;
                    }
                    let off = off.min(m);
                    if off > cursor {
                        chain.process(&mut buf.left[cursor..off], &mut buf.right[cursor..off]);
                        cursor = off;
                    }
                    chain.apply_cc(cc, value);
                }
                if cursor < m {
                    chain.process(&mut buf.left[cursor..m], &mut buf.right[cursor..m]);
                }
            }
            for i in 0..n {
                out_l[i] += buf.left[i];
                out_r[i] += buf.right[i];
            }
        }
        true
    }
}

/// 一条输入消息 → `CpuSynth` 事件。
fn send_message(synth: &mut CpuSynth, msg: MidiInputMessage, sample: u64) {
    let ch = |c: u8| c & 0x0F;
    match msg {
        MidiInputMessage::NoteOn {
            channel,
            key,
            velocity,
        } => {
            let channel = ch(channel);
            if velocity == 0 {
                synth.send_event(SynthEvent::NoteOff {
                    sample,
                    channel,
                    key,
                });
            } else {
                synth.send_event(SynthEvent::NoteOn {
                    track: u16::from(channel),
                    sample,
                    channel,
                    key,
                    velocity,
                    end_sample: u64::MAX,
                });
            }
        }
        MidiInputMessage::NoteOff { channel, key } => {
            synth.send_event(SynthEvent::NoteOff {
                sample,
                channel: ch(channel),
                key,
            });
        }
        MidiInputMessage::ControlChange {
            channel,
            controller,
            value,
        } => {
            let channel = ch(channel);
            synth.send_event(SynthEvent::Control {
                sample,
                channel,
                event: ControlEvent::Raw(controller, f32::from(value)),
            });
        }
        MidiInputMessage::ProgramChange { channel, program } => {
            synth.send_event(SynthEvent::Control {
                sample,
                channel: ch(channel),
                event: ControlEvent::ProgramChange(program),
            });
        }
        MidiInputMessage::ChannelPressure { channel, value } => {
            synth.send_event(SynthEvent::Control {
                sample,
                channel: ch(channel),
                event: ControlEvent::ChannelPressure(f32::from(value)),
            });
        }
        MidiInputMessage::PolyphonicPressure {
            channel,
            key,
            value,
        } => {
            synth.send_event(SynthEvent::Control {
                sample,
                channel: ch(channel),
                event: ControlEvent::KeyPressure {
                    key,
                    value: f32::from(value),
                },
            });
        }
        MidiInputMessage::PitchBend { channel, value } => {
            let bend = (f32::from(value.min(16_383)) - 8192.0) / 8192.0;
            synth.send_event(SynthEvent::Control {
                sample,
                channel: ch(channel),
                event: ControlEvent::PitchBend(bend),
            });
        }
    }
}

/// 可独立运行的实时合成器（Yinhe Synth 服务核心）。
///
/// 生命周期不依赖工程/走带/插件：挂接一个 [`MidiLiveReceiver`] 后，调用方按音频块
/// 节奏调用 [`Self::render_block`]；也可显式注入输出块时钟 [`Self::set_block_clock`]。
/// 共享音色资源由 `CpuSynth` 的进程级 key map 缓存天然复用；线程池可注入。
pub struct LiveSynth {
    sample_rate: u32,
    input: LiveInputPipeline,
    core: LiveSynthCore,
    due_scratch: Vec<LiveDueMessage>,
    panic_count: u64,
    adaptive_enabled: bool,
    user_max_voices: usize,
    budget: AdaptiveVoiceBudget,
    effective_budget: usize,
}

impl LiveSynth {
    pub fn new(sample_rate: u32, interpolation: u32, pool: Option<Arc<rayon::ThreadPool>>) -> Self {
        let max_voices = yinhe_types::DEFAULT_MAX_VOICES;
        Self {
            sample_rate,
            input: LiveInputPipeline::new(),
            core: LiveSynthCore::new(sample_rate, interpolation, pool),
            due_scratch: Vec::new(),
            panic_count: 0,
            adaptive_enabled: false,
            user_max_voices: max_voices,
            budget: AdaptiveVoiceBudget::new(max_voices),
            effective_budget: max_voices,
        }
    }

    pub fn load_soundfonts(&mut self, paths: &[std::path::PathBuf]) -> Result<(), String> {
        self.core.load_soundfonts(paths)
    }

    /// 在线替换已解析的 key map（16 个输入通道共享同一份 Arc），不重置声部、
    /// 通道状态、DSP 或输出时钟；用于全局音色库在线切换。
    pub(crate) fn install_key_map_all(&mut self, maps: Arc<Vec<KeyMapEntry>>) {
        let all: Vec<u32> = (0..LIVE_CHANNELS as u32).collect();
        self.core.synth.install_dense_key_map(&all, maps);
    }

    pub fn attach_input_queue(&mut self, rx: MidiLiveReceiver) {
        self.input.attach_queue(rx);
    }

    pub fn set_block_clock(&mut self, clock: LiveBlockClock) {
        self.input.set_block_clock(clock);
    }

    /// 固定输入→输出延迟补偿（帧）：将事件时间映射到预渲染 ring 之后的输出帧，
    /// 避免事件落在已渲染区域而被逐批平移到块首。
    pub(crate) fn set_input_latency_frames(&mut self, frames: u32) {
        self.input.set_input_latency_frames(frames);
    }

    pub fn set_timing_probe(&mut self, probe: Option<SoftSynthTimingProbe>) {
        self.input.set_timing_probe(probe);
    }

    pub fn set_max_voices(&mut self, max: usize) {
        self.user_max_voices = max;
        self.budget.reset(max);
        self.effective_budget = max;
        self.core.set_max_voices(max);
    }

    pub fn set_key_voice_limit(&mut self, limit: Option<usize>) {
        self.core.set_key_voice_limit(limit);
    }

    /// 启用/关闭实时自适应复音预算（默认关闭；独立服务与基准可显式开启）。
    pub fn set_adaptive_budget(&mut self, enabled: bool) {
        self.adaptive_enabled = enabled;
        self.budget.reset(self.user_max_voices);
        self.effective_budget = self.user_max_voices;
        self.core.set_max_voices(self.user_max_voices);
    }

    pub fn needs_render(&self) -> bool {
        self.input.needs_render() || self.core.needs_render()
    }

    /// 渲染一个音频块并覆盖写 `out_l/out_r[..frames]`。
    ///
    /// `headroom`：输出 ring 中尚未播放的余量（0..1，用于自适应复音预算）；
    /// 未启用自适应时忽略。返回本块是否产生/处理了音频。
    pub fn render_block(
        &mut self,
        frames: usize,
        out_l: &mut [f32],
        out_r: &mut [f32],
        headroom: f32,
    ) -> bool {
        let len_l = frames.min(out_l.len());
        let len_r = frames.min(out_r.len());
        let n = len_l.min(len_r);
        if frames == 0 {
            return false;
        }
        out_l[..len_l].fill(0.0);
        out_r[..len_r].fill(0.0);
        let timed = self.adaptive_enabled;
        let t0 = timed.then(Instant::now);
        let mut due = std::mem::take(&mut self.due_scratch);
        due.clear();
        #[cfg(feature = "tracy")]
        let input_span = tracy_client::span!("LiveSynth::InputSchedule");
        let outcome = self.input.poll_block(self.sample_rate, frames, &mut due);
        #[cfg(feature = "tracy")]
        drop(input_span);
        match outcome {
            LiveInputPoll::Overflow => {
                // 溢出批次已丢弃、调度器已清空：复位音源与通道 DSP，避免卡音。
                self.panic_count = self.panic_count.saturating_add(1);
                self.core.reset();
                self.due_scratch = due;
                return false;
            }
            LiveInputPoll::NoQueue | LiveInputPoll::Scheduled => {}
        }
        for item in due.drain(..) {
            self.core.push_block(item.offset_frames, item.message);
        }
        self.due_scratch = due;
        #[cfg(feature = "tracy")]
        let render_span = tracy_client::span!("LiveSynth::RenderMixed");
        let produced = self
            .core
            .render_mixed(frames, &mut out_l[..n], &mut out_r[..n]);
        #[cfg(feature = "tracy")]
        drop(render_span);
        if let Some(t0) = t0 {
            let elapsed = t0.elapsed();
            let block_duration =
                Duration::from_secs_f64(frames as f64 / f64::from(self.sample_rate.max(1)));
            let active = self.core.voice_stats().active;
            self.effective_budget = self
                .budget
                .update(elapsed, block_duration, headroom, active);
            self.core.set_max_voices(self.effective_budget);
        }
        produced
    }

    pub fn schedule_stats(&self) -> LiveScheduleStats {
        self.input.schedule_stats()
    }

    pub fn queue_stats(&self) -> Option<MidiLiveQueueStats> {
        self.input.queue_stats()
    }

    /// 队列溢出导致的 panic 复位次数（累计）。
    pub fn overflow_count(&self) -> u64 {
        self.input.overflow_events()
    }

    /// 合成器复位总次数（当前仅有溢出路径，累计）。
    pub fn panic_count(&self) -> u64 {
        self.panic_count
    }

    /// 手动 Panic：丢弃积压输入、清空所有声部/通道状态并复位调度时钟，
    /// 保留已加载音色库与合成器线程池，随后可立即接受新音符。
    pub fn panic(&mut self) {
        self.input.discard_queue_and_clear();
        self.core.reset();
        self.due_scratch.clear();
        self.panic_count = self.panic_count.saturating_add(1);
    }

    pub fn active_voices(&self) -> usize {
        self.core.voice_count()
    }

    pub fn voice_stats(&self) -> VoiceStats {
        self.core.voice_stats()
    }

    pub fn effective_voice_budget(&self) -> usize {
        self.effective_budget
    }

    pub fn max_voices(&self) -> usize {
        self.user_max_voices
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live_queue::midi_live_queue;
    use std::path::Path;
    use std::time::Instant;

    fn write_tone(dir: &Path) -> std::path::PathBuf {
        let wav = dir.join("tone.wav");
        let sfz = dir.join("tone.sfz");
        let sr = 48_000u32;
        let mut w = hound::WavWriter::create(
            &wav,
            hound::WavSpec {
                channels: 1,
                sample_rate: sr,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for i in 0..sr as usize {
            let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.6;
            w.write_sample((s * i16::MAX as f32) as i16).unwrap();
        }
        w.finalize().unwrap();
        std::fs::write(
            &sfz,
            "<region>\nsample=tone.wav key=60 ampeg_release=0.05\n",
        )
        .unwrap();
        sfz
    }

    fn peak(l: &[f32], r: &[f32]) -> f32 {
        l.iter()
            .chain(r.iter())
            .fold(0.0f32, |m, &s| m.max(s.abs()))
    }

    #[test]
    fn live_synth_renders_queue_and_reports_stats() {
        let dir = tempfile::tempdir().unwrap();
        let sfz = write_tone(dir.path());
        let mut synth = LiveSynth::new(48_000, 0, None);
        synth.load_soundfonts(&[sfz]).unwrap();
        synth.set_max_voices(1024);
        synth.set_key_voice_limit(Some(4));
        let (mut tx, rx) = midi_live_queue(16);
        synth.attach_input_queue(rx);
        let at = Instant::now();
        tx.send(TimedLiveMidiMessage {
            at,
            message: MidiInputMessage::NoteOn {
                channel: 0,
                key: 60,
                velocity: 100,
            },
        });
        tx.send(TimedLiveMidiMessage {
            at,
            message: MidiInputMessage::NoteOn {
                channel: 0,
                key: 60,
                velocity: 100,
            },
        });
        let q = synth.queue_stats().unwrap();
        assert_eq!(q.peak_occupancy, 2);
        assert_eq!(q.occupancy, 2);
        assert_eq!(q.dropped_total, 0);

        let mut l = vec![0.0f32; 512];
        let mut r = vec![0.0f32; 512];
        assert!(synth.render_block(512, &mut l, &mut r, 0.5));
        assert!(peak(&l, &r) > 0.01, "实时队列事件应发声");
        assert_eq!(
            synth.active_voices(),
            1,
            "同帧同参数 NoteOn 合批为 1 个 voice"
        );
        let q = synth.queue_stats().unwrap();
        assert_eq!(q.occupancy, 0);
        assert_eq!(q.peak_occupancy, 2);

        // 同一键两次 NoteOff 后释放完。
        let (mut tx2, rx2) = midi_live_queue(16);
        synth.attach_input_queue(rx2);
        for _ in 0..2 {
            tx2.send(TimedLiveMidiMessage {
                at: Instant::now(),
                message: MidiInputMessage::NoteOff {
                    channel: 0,
                    key: 60,
                },
            });
        }
        for _ in 0..12 {
            synth.render_block(512, &mut l, &mut r, 0.5);
        }
        assert_eq!(synth.active_voices(), 0, "两次 NoteOff 后应释放完");
        assert_eq!(synth.panic_count(), 0);
    }

    #[test]
    fn live_synth_overflow_resets_and_accepts_new_notes() {
        let dir = tempfile::tempdir().unwrap();
        let sfz = write_tone(dir.path());
        let mut synth = LiveSynth::new(48_000, 0, None);
        synth.load_soundfonts(&[sfz]).unwrap();
        let (mut tx, rx) = midi_live_queue(2);
        synth.attach_input_queue(rx);
        let at = Instant::now();
        for key in [60, 62, 64] {
            tx.send(TimedLiveMidiMessage {
                at,
                message: MidiInputMessage::NoteOn {
                    channel: 0,
                    key,
                    velocity: 100,
                },
            });
        }
        let mut l = vec![0.0f32; 512];
        let mut r = vec![0.0f32; 512];
        assert!(!synth.render_block(512, &mut l, &mut r, 0.5));
        assert_eq!(peak(&l, &r), 0.0, "溢出批次不得残留发声");
        assert_eq!(synth.overflow_count(), 1);
        assert_eq!(synth.panic_count(), 1);
        let q = synth.queue_stats().unwrap();
        assert_eq!(q.dropped_total, 1);
        assert_eq!(q.peak_occupancy, 2);
        assert_eq!(q.occupancy, 0);

        // 复位后队列仍可用：新音符正常发声。
        let (mut tx2, rx2) = midi_live_queue(16);
        synth.attach_input_queue(rx2);
        tx2.send(TimedLiveMidiMessage {
            at: Instant::now(),
            message: MidiInputMessage::NoteOn {
                channel: 0,
                key: 60,
                velocity: 100,
            },
        });
        assert!(synth.render_block(512, &mut l, &mut r, 0.5));
        assert!(peak(&l, &r) > 0.01, "溢出复位后新音符应恢复发声");
    }
}
