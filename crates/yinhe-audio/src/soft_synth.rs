//! 应用级 Yinhe Synth 独立软音源服务（第一版：macOS 单端口 / 16 通道 / 独立输出流）。
//!
//! 生命周期独立于工程 `AudioEngine`：无工程、欢迎页、切换/关闭工程都不会停止它。
//! 数据路径：
//! `CoreMIDI 虚拟目的端 → 无锁实时队列 → LiveSynth（CpuSynth + 16 通道 DSP）→
//!  主音量 → 限幅前输出防线 → VolumeLimiter → 限幅后防线 → 输出 ring → CoreAudio`。
//! 渲染线程与设备回调不读取工程模型、不共享工程混音台，也不进入工程导出。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use yinhe_dsp::dsp::limiter::VolumeLimiter;
use yinhe_types::Interpolation;

use crate::audio_out::{self, BufferSize, OutputFormat, OutputTiming};
use crate::live_queue::{MidiLiveReceiver, TimedLiveMidiMessage, midi_live_queue};
use crate::live_synth::LiveSynth;
use crate::live_timeline::{LiveClockProducer, LiveOutputClockShared};
use crate::midi_message::MidiInputMessage;
use crate::output_guard::{
    OutputSafetyDiagnostics, OutputSafetyShared, OutputSafetyStats, guard_output_block,
};
use crate::soft_synth_probe::SoftSynthTimingProbe;

/// 默认虚拟 MIDI 目的端名称。
pub const DEFAULT_SOFT_SYNTH_PORT_NAME: &str = "Yinhe Synth";
/// 实时 MIDI 无锁队列容量（与端到端实验一致；可吸收 60k 级突发）。
pub(crate) const SOFT_SYNTH_QUEUE_CAPACITY: usize = 65_536;
/// 渲染块长（与工程实时块 256 帧对齐，约 5.3ms @48k）。
pub(crate) const SOFT_SYNTH_BLOCK_FRAMES: usize = 256;
/// 输出 ring 预渲染目标（约 21ms @48k）：兼顾交互延迟与黑乐谱突发。
pub(crate) const SOFT_SYNTH_TARGET_FRAMES: usize = 1024;
/// 输出 ring 物理容量（帧）。
pub(crate) const SOFT_SYNTH_RING_FRAMES: usize = 16_384;
/// 默认主音量（线性；两路独立输出同时运行时留出系统混音余量）。
pub const DEFAULT_SOFT_SYNTH_VOLUME: f32 = 0.5;

/// 软音源启动配置（应用层从设置构造）。
#[derive(Clone, Debug, PartialEq)]
pub struct SoftSynthConfig {
    pub port_name: String,
    pub soundfont_paths: Vec<PathBuf>,
    pub master_volume: f32,
    pub max_voices: usize,
    pub key_voice_limit: Option<usize>,
    pub adaptive_budget: bool,
    pub interpolation: u32,
}

impl Default for SoftSynthConfig {
    fn default() -> Self {
        Self {
            port_name: DEFAULT_SOFT_SYNTH_PORT_NAME.to_string(),
            soundfont_paths: Vec::new(),
            master_volume: DEFAULT_SOFT_SYNTH_VOLUME,
            max_voices: yinhe_types::DEFAULT_MAX_VOICES,
            key_voice_limit: Some(yinhe_types::DEFAULT_KEY_VOICE_LIMIT),
            adaptive_budget: true,
            interpolation: Interpolation::Linear.code(),
        }
    }
}

/// 软音源运行状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoftSynthState {
    Stopped,
    Starting,
    Running,
    Error,
}

impl SoftSynthState {
    fn code(self) -> u8 {
        match self {
            Self::Stopped => 0,
            Self::Starting => 1,
            Self::Running => 2,
            Self::Error => 3,
        }
    }

    fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Starting,
            2 => Self::Running,
            3 => Self::Error,
            _ => Self::Stopped,
        }
    }
}

/// 软音源诊断快照（UI 显示 / 自动化测试读取）。
#[derive(Clone, Debug, PartialEq)]
pub struct SoftSynthStatus {
    pub state: SoftSynthState,
    pub port_name: String,
    pub sample_rate: u32,
    pub error: Option<String>,
    pub active_voices: usize,
    pub fading_voices: usize,
    pub effective_voice_budget: usize,
    pub queue_capacity: usize,
    pub queue_occupancy: usize,
    pub queue_peak: usize,
    pub dropped_total: u64,
    pub overflow_count: u64,
    pub panic_count: u64,
    pub scheduled_events: u64,
    pub late_events: u64,
    pub late_max_frames: u64,
    pub pending_peak: usize,
    pub received_events: u64,
    pub rendered_blocks: u64,
    /// 固定输入→输出延迟补偿（帧）。
    pub input_latency_frames: u32,
    /// 输出回调历史上观测到的最大单次消费帧数。
    pub output_callback_frames: u32,
    /// 输出回调播放时刻相对当前墙钟的最大提前量（帧）。
    pub output_playback_delay_frames: u32,
    /// 已应用的最新全局音色库更新代次（0 = 启动时初始加载）。
    pub soundfont_generation: u64,
    /// 最近一块最终输出的峰值（限幅/防线之后）。
    pub output_peak: f32,
    /// 运行以来最终输出峰值。
    pub output_peak_max: f32,
    pub underrun_frames: u64,
    pub underrun_callbacks: u64,
    pub output_safety: OutputSafetyDiagnostics,
}

impl SoftSynthStatus {
    /// 正常路径：不处于错误状态、无加载错误且最终输出安全防线从未触发。
    pub fn is_clean(&self) -> bool {
        self.state != SoftSynthState::Error && self.error.is_none() && self.output_safety.is_clean()
    }
}

struct SoftSynthStatusShared {
    state: AtomicU8,
    port_name: Mutex<String>,
    error: Mutex<Option<String>>,
    sample_rate: AtomicU32,
    active_voices: AtomicUsize,
    fading_voices: AtomicUsize,
    effective_voice_budget: AtomicUsize,
    queue_capacity: AtomicUsize,
    queue_occupancy: AtomicUsize,
    queue_peak: AtomicUsize,
    dropped_total: AtomicU64,
    overflow_count: AtomicU64,
    panic_count: AtomicU64,
    scheduled_events: AtomicU64,
    late_events: AtomicU64,
    late_max_frames: AtomicU64,
    pending_peak: AtomicUsize,
    received_events: AtomicU64,
    rendered_blocks: AtomicU64,
    input_latency_frames: AtomicU32,
    output_callback_frames: AtomicU32,
    output_playback_delay_frames: AtomicU32,
    /// 最新请求的音色库更新代次（用于丢弃过期加载结果）。
    sf_generation: AtomicU64,
    /// 最新已应用的音色库更新代次。
    soundfont_generation: AtomicU64,
    output_peak_bits: AtomicU32,
    output_peak_max_bits: AtomicU32,
    underrun_frames: AtomicU64,
    underrun_callbacks: AtomicU64,
    output_safety: Arc<OutputSafetyShared>,
}

impl SoftSynthStatusShared {
    fn new(port_name: String, effective_budget: usize) -> Self {
        Self {
            state: AtomicU8::new(SoftSynthState::Starting.code()),
            port_name: Mutex::new(port_name),
            error: Mutex::new(None),
            sample_rate: AtomicU32::new(0),
            active_voices: AtomicUsize::new(0),
            fading_voices: AtomicUsize::new(0),
            effective_voice_budget: AtomicUsize::new(effective_budget),
            queue_capacity: AtomicUsize::new(0),
            queue_occupancy: AtomicUsize::new(0),
            queue_peak: AtomicUsize::new(0),
            dropped_total: AtomicU64::new(0),
            overflow_count: AtomicU64::new(0),
            panic_count: AtomicU64::new(0),
            scheduled_events: AtomicU64::new(0),
            late_events: AtomicU64::new(0),
            late_max_frames: AtomicU64::new(0),
            pending_peak: AtomicUsize::new(0),
            received_events: AtomicU64::new(0),
            rendered_blocks: AtomicU64::new(0),
            input_latency_frames: AtomicU32::new(0),
            output_callback_frames: AtomicU32::new(0),
            output_playback_delay_frames: AtomicU32::new(0),
            sf_generation: AtomicU64::new(0),
            soundfont_generation: AtomicU64::new(0),
            output_peak_bits: AtomicU32::new(0.0f32.to_bits()),
            output_peak_max_bits: AtomicU32::new(0.0f32.to_bits()),
            underrun_frames: AtomicU64::new(0),
            underrun_callbacks: AtomicU64::new(0),
            output_safety: Arc::new(OutputSafetyShared::default()),
        }
    }

    fn set_state(&self, state: SoftSynthState) {
        self.state.store(state.code(), Ordering::Release);
    }

    fn state(&self) -> SoftSynthState {
        SoftSynthState::from_code(self.state.load(Ordering::Acquire))
    }

    fn set_error(&self, message: String) {
        *self.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(message);
        self.set_state(SoftSynthState::Error);
    }

    /// 运行中的非致命错误（例如在线切换音色库失败）：保留服务/端口与旧音色。
    fn set_error_keep_state(&self, message: String) {
        *self.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(message);
    }

    /// 成功加载新音色库后清除错误；若之前因初始音色库失败处于 Error，则恢复到 Running。
    fn clear_error(&self) {
        *self.error.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if self.state() == SoftSynthState::Error {
            self.set_state(SoftSynthState::Running);
        }
    }

    fn snapshot(&self) -> SoftSynthStatus {
        SoftSynthStatus {
            state: self.state(),
            port_name: self
                .port_name
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            sample_rate: self.sample_rate.load(Ordering::Relaxed),
            error: self.error.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            active_voices: self.active_voices.load(Ordering::Relaxed),
            fading_voices: self.fading_voices.load(Ordering::Relaxed),
            effective_voice_budget: self.effective_voice_budget.load(Ordering::Relaxed),
            queue_capacity: self.queue_capacity.load(Ordering::Relaxed),
            queue_occupancy: self.queue_occupancy.load(Ordering::Relaxed),
            queue_peak: self.queue_peak.load(Ordering::Relaxed),
            dropped_total: self.dropped_total.load(Ordering::Relaxed),
            overflow_count: self.overflow_count.load(Ordering::Relaxed),
            panic_count: self.panic_count.load(Ordering::Relaxed),
            scheduled_events: self.scheduled_events.load(Ordering::Relaxed),
            late_events: self.late_events.load(Ordering::Relaxed),
            late_max_frames: self.late_max_frames.load(Ordering::Relaxed),
            pending_peak: self.pending_peak.load(Ordering::Relaxed),
            received_events: self.received_events.load(Ordering::Relaxed),
            rendered_blocks: self.rendered_blocks.load(Ordering::Relaxed),
            input_latency_frames: self.input_latency_frames.load(Ordering::Relaxed),
            output_callback_frames: self.output_callback_frames.load(Ordering::Relaxed),
            output_playback_delay_frames: self.output_playback_delay_frames.load(Ordering::Relaxed),
            soundfont_generation: self.soundfont_generation.load(Ordering::Acquire),
            output_peak: f32::from_bits(self.output_peak_bits.load(Ordering::Relaxed)),
            output_peak_max: f32::from_bits(self.output_peak_max_bits.load(Ordering::Relaxed)),
            underrun_frames: self.underrun_frames.load(Ordering::Relaxed),
            underrun_callbacks: self.underrun_callbacks.load(Ordering::Relaxed),
            output_safety: self.output_safety.load(),
        }
    }
}

enum SoftSynthCmd {
    SetMasterVolume(f32),
    SetPolyphony {
        max_voices: usize,
        key_voice_limit: Option<usize>,
    },
    SetAdaptiveBudget(bool),
    Panic,
}

/// 软音源输出后端：生产默认跟随系统默认输出设备；`Null` 用于受控离线验证。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoftSynthOutputMode {
    SystemDefault,
    Null,
}

enum ServiceInput {
    VirtualPort,
    #[cfg(test)]
    ExternalQueue(MidiLiveReceiver),
}

enum SfLoadCmd {
    Load {
        generation: u64,
        paths: Vec<PathBuf>,
    },
    Shutdown,
}

struct SfLoadResult {
    generation: u64,
    result: Result<Arc<Vec<yinhe_synth::KeyMapEntry>>, String>,
}

/// 空输出线程 Drop 时置位停止并 join，避免启动失败/提前返回时线程泄漏。
struct NullOutGuard {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Drop for NullOutGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// 音色库后台加载线程 Drop 时发送 Shutdown 并 join。
struct LoaderGuard {
    tx: Sender<SfLoadCmd>,
    handle: Option<JoinHandle<()>>,
}

impl Drop for LoaderGuard {
    fn drop(&mut self) {
        let _ = self.tx.send(SfLoadCmd::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn load_soundfont_maps(
    paths: &[PathBuf],
    sample_rate: u32,
    interpolation: u32,
) -> Result<Arc<Vec<yinhe_synth::KeyMapEntry>>, String> {
    for path in paths {
        if !path.is_file() {
            return Err(format!("找不到音色库: {}", path.display()));
        }
    }
    yinhe_synth::load_key_maps_merged(paths, sample_rate, interpolation)
}

/// 独立软音源渲染核心（无设备/无 MIDI 端口依赖，便于离线与并发测试）。
pub(crate) struct SoftSynthEngine {
    pub(crate) synth: LiveSynth,
    sample_rate: u32,
    interpolation: u32,
    limiter: VolumeLimiter,
    master_volume: f32,
    left: Vec<f32>,
    right: Vec<f32>,
    interleaved: Vec<f32>,
    safety: OutputSafetyStats,
    last_peak: f32,
    peak_max: f32,
}

impl SoftSynthEngine {
    #[cfg(test)]
    pub(crate) fn new(
        sample_rate: u32,
        config: &SoftSynthConfig,
        pool: Option<Arc<rayon::ThreadPool>>,
    ) -> Result<Self, String> {
        let mut engine = Self::new_without_soundfonts(sample_rate, config, pool)?;
        engine.load_soundfont_paths(&config.soundfont_paths)?;
        Ok(engine)
    }

    /// 创建尚未加载音色库的引擎；音色库由调用方单独加载（服务可把加载失败降级为非致命）。
    pub(crate) fn new_without_soundfonts(
        sample_rate: u32,
        config: &SoftSynthConfig,
        pool: Option<Arc<rayon::ThreadPool>>,
    ) -> Result<Self, String> {
        if sample_rate == 0 {
            return Err("采样率无效".to_string());
        }
        let mut synth = LiveSynth::new(sample_rate, config.interpolation, pool);
        synth.set_max_voices(config.max_voices.max(1));
        synth.set_key_voice_limit(config.key_voice_limit);
        synth.set_adaptive_budget(config.adaptive_budget);
        Ok(Self {
            synth,
            sample_rate,
            interpolation: config.interpolation,
            limiter: VolumeLimiter::new(sample_rate),
            master_volume: config.master_volume.clamp(0.0, 1.0),
            left: Vec::new(),
            right: Vec::new(),
            interleaved: Vec::new(),
            safety: OutputSafetyStats::default(),
            last_peak: 0.0,
            peak_max: 0.0,
        })
    }

    /// 加载/替换 16 个通道的音色库（空列表 = 清空映射、输出静音）。
    pub(crate) fn load_soundfont_paths(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        let maps = load_soundfont_maps(paths, self.sample_rate, self.interpolation)?;
        self.synth.install_key_map_all(maps);
        Ok(())
    }

    /// 安装后台线程已加载好的 key map（在线切换不阻塞、不重置状态）。
    pub(crate) fn install_key_map_arc(&mut self, maps: Arc<Vec<yinhe_synth::KeyMapEntry>>) {
        self.synth.install_key_map_all(maps);
    }

    pub(crate) fn attach_input_queue(&mut self, rx: MidiLiveReceiver) {
        self.synth.attach_input_queue(rx);
    }

    pub(crate) fn set_block_clock(&mut self, clock: crate::live_timeline::LiveBlockClock) {
        self.synth.set_block_clock(clock);
    }

    pub(crate) fn set_input_latency_frames(&mut self, frames: u32) {
        self.synth.set_input_latency_frames(frames);
    }

    pub(crate) fn set_timing_probe(&mut self, probe: Option<SoftSynthTimingProbe>) {
        self.synth.set_timing_probe(probe);
    }

    pub(crate) fn set_master_volume(&mut self, volume: f32) {
        self.master_volume = volume.clamp(0.0, 1.0);
    }

    pub(crate) fn set_polyphony(&mut self, max_voices: usize, key_voice_limit: Option<usize>) {
        self.synth.set_max_voices(max_voices.max(1));
        self.synth.set_key_voice_limit(key_voice_limit);
    }

    pub(crate) fn set_adaptive_budget(&mut self, enabled: bool) {
        self.synth.set_adaptive_budget(enabled);
    }

    /// 手动清音：清空声部、输入积压与 scheduler，保留音色库与线程池。
    pub(crate) fn panic(&mut self) {
        self.synth.panic();
        self.limiter.reset();
    }

    /// 渲染一块并返回交错立体声最终输出（已应用主音量、限幅前后两道防线）。
    pub(crate) fn render_block(&mut self, frames: usize, headroom: f32) -> &[f32] {
        if frames == 0 {
            return &[];
        }
        if self.left.len() < frames {
            self.left.resize(frames, 0.0);
            self.right.resize(frames, 0.0);
            self.interleaved.resize(frames * 2, 0.0);
        }
        let left = &mut self.left[..frames];
        let right = &mut self.right[..frames];
        let _ = self.synth.render_block(frames, left, right, headroom);
        let volume = self.master_volume;
        for i in 0..frames {
            self.interleaved[i * 2] = left[i] * volume;
            self.interleaved[i * 2 + 1] = right[i] * volume;
        }
        self.process_final_output(frames);
        &self.interleaved[..frames * 2]
    }

    /// 主音量之后的最终出口：限幅前防线 → VolumeLimiter → 限幅后防线。
    fn process_final_output(&mut self, frames: usize) {
        let out = &mut self.interleaved[..frames * 2];
        // 限幅前防线：拦截 LiveSynth/通道 DSP 产生的非有限值与溢出级尖峰；
        // 若只检查限幅后样本，限幅器会把异常尖峰压小并掩盖根因。
        let pre = guard_output_block(out);
        if !pre.is_clean() {
            self.safety.record(pre);
            self.limiter.reset();
        } else {
            self.limiter.limit(out);
            let post = guard_output_block(out);
            if !post.is_clean() {
                self.safety.record(post);
                self.limiter.reset();
            }
        }
        self.last_peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        self.peak_max = self.peak_max.max(self.last_peak);
    }

    pub(crate) fn output_safety(&self) -> OutputSafetyStats {
        self.safety
    }

    pub(crate) fn last_peak(&self) -> f32 {
        self.last_peak
    }

    pub(crate) fn peak_max(&self) -> f32 {
        self.peak_max
    }
}

/// 设备回调/空输出线程共用的 ring 消费 + 时钟锚点 + 欠载统计 + 最终防线。
struct AudioRingPlayer {
    consumer: rtrb::Consumer<f32>,
    clock: Arc<LiveOutputClockShared>,
    scheduled_frames: u64,
    shared: Arc<SoftSynthStatusShared>,
}

impl AudioRingPlayer {
    fn process(&mut self, data: &mut [f32], timing: OutputTiming) {
        let frames = (data.len() / 2) as u64;
        self.clock.record_callback_frames(frames as u32);
        let now = Instant::now();
        let playback = timing
            .playback_instant
            .unwrap_or_else(|| now + timing.playback_delay);
        self.clock
            .record_playback_delay(playback.saturating_duration_since(now));
        self.clock.publish_anchor(playback, self.scheduled_frames);
        self.scheduled_frames = self.scheduled_frames.saturating_add(frames);

        let mut popped = 0usize;
        for slot in data.iter_mut() {
            match self.consumer.pop() {
                Ok(v) => {
                    *slot = v;
                    popped += 1;
                }
                Err(_) => break,
            }
        }
        if popped < data.len() {
            let missing = data.len() - popped;
            data[popped..].fill(0.0);
            let missing_frames = (missing / 2) as u64;
            self.shared
                .underrun_frames
                .fetch_add(missing_frames, Ordering::Relaxed);
            self.shared
                .underrun_callbacks
                .fetch_add(1, Ordering::Relaxed);
            self.clock.add_underrun_frames(missing_frames);
        }
        let fault = guard_output_block(data);
        if !fault.is_clean() {
            self.shared.output_safety.record_device(fault);
        }
    }
}

fn midi_event_to_message(ev: &yinhe_midi_io::MidiEvent) -> Option<MidiInputMessage> {
    Some(match *ev {
        yinhe_midi_io::MidiEvent::NoteOn {
            channel,
            key,
            velocity,
        } => MidiInputMessage::NoteOn {
            channel,
            key,
            velocity,
        },
        yinhe_midi_io::MidiEvent::NoteOff { channel, key } => {
            MidiInputMessage::NoteOff { channel, key }
        }
        yinhe_midi_io::MidiEvent::ControlChange {
            channel,
            controller,
            value,
        } => MidiInputMessage::ControlChange {
            channel,
            controller,
            value,
        },
        yinhe_midi_io::MidiEvent::ProgramChange { channel, program } => {
            MidiInputMessage::ProgramChange { channel, program }
        }
        yinhe_midi_io::MidiEvent::ChannelPressure { channel, value } => {
            MidiInputMessage::ChannelPressure { channel, value }
        }
        yinhe_midi_io::MidiEvent::PolyphonicPressure {
            channel,
            key,
            value,
        } => MidiInputMessage::PolyphonicPressure {
            channel,
            key,
            value,
        },
        yinhe_midi_io::MidiEvent::PitchBend { channel, value } => {
            MidiInputMessage::PitchBend { channel, value }
        }
        yinhe_midi_io::MidiEvent::System { .. } => return None,
    })
}

/// 生产级 Yinhe Synth 服务：持有虚拟 MIDI 目的端、独立输出流与渲染线程。
///
/// 启用/禁用由应用层管理；Drop/`stop` 会停止线程并完整释放端口、输出流与渲染资源。
pub struct SoftSynthService {
    shared: Arc<SoftSynthStatusShared>,
    stop: Arc<AtomicBool>,
    cmd_tx: Sender<SoftSynthCmd>,
    loader_tx: Sender<SfLoadCmd>,
    join: Option<JoinHandle<()>>,
}

impl SoftSynthService {
    /// 启用软音源：立即返回控制句柄，音色加载/端口创建/输出流建立都在后台线程完成，
    /// 进度与错误通过 [`Self::status`] 反馈。
    pub fn start(config: SoftSynthConfig) -> Result<Self, String> {
        Self::start_with_output(config, SoftSynthOutputMode::SystemDefault)
    }

    /// 按指定输出后端启动：`SystemDefault` 为正式输出设备，`Null` 为空输出（离线/受控验证）。
    pub fn start_with_output(
        config: SoftSynthConfig,
        output_mode: SoftSynthOutputMode,
    ) -> Result<Self, String> {
        Self::start_inner(config, output_mode, ServiceInput::VirtualPort, None)
    }

    /// 带时序探针启动（基准/诊断用）：探针关闭时生产路径零额外开销。
    pub fn start_with_output_and_probe(
        config: SoftSynthConfig,
        output_mode: SoftSynthOutputMode,
        probe: Option<SoftSynthTimingProbe>,
    ) -> Result<Self, String> {
        Self::start_inner(config, output_mode, ServiceInput::VirtualPort, probe)
    }

    #[cfg(test)]
    fn start_with_queue_for_test(
        config: SoftSynthConfig,
        output_mode: SoftSynthOutputMode,
        rx: MidiLiveReceiver,
    ) -> Result<Self, String> {
        Self::start_inner(config, output_mode, ServiceInput::ExternalQueue(rx), None)
    }

    fn start_inner(
        config: SoftSynthConfig,
        output_mode: SoftSynthOutputMode,
        input: ServiceInput,
        probe: Option<SoftSynthTimingProbe>,
    ) -> Result<Self, String> {
        let port_name = config.port_name.clone();
        let shared = Arc::new(SoftSynthStatusShared::new(
            port_name,
            config.max_voices.max(1),
        ));
        let stop = Arc::new(AtomicBool::new(false));
        let (cmd_tx, cmd_rx) = unbounded();
        let (loader_tx, loader_rx) = unbounded();
        let thread_loader_tx = loader_tx.clone();
        let thread_shared = Arc::clone(&shared);
        let thread_stop = Arc::clone(&stop);
        let join = thread::Builder::new()
            .name("yinhe-soft-synth".into())
            .spawn(move || {
                let result = run_service_inner(
                    config,
                    Arc::clone(&thread_shared),
                    Arc::clone(&thread_stop),
                    cmd_rx,
                    output_mode,
                    input,
                    probe,
                    loader_rx,
                    thread_loader_tx,
                );
                match result {
                    Ok(()) => {
                        if thread_shared.state() != SoftSynthState::Error {
                            thread_shared.set_state(SoftSynthState::Stopped);
                        }
                    }
                    Err(e) => thread_shared.set_error(e),
                }
            })
            .map_err(|e| format!("启动软音源线程失败: {e}"))?;
        Ok(Self {
            shared,
            stop,
            cmd_tx,
            loader_tx,
            join: Some(join),
        })
    }

    pub fn status(&self) -> SoftSynthStatus {
        self.shared.snapshot()
    }

    pub fn set_master_volume(&self, volume: f32) {
        let _ = self.cmd_tx.send(SoftSynthCmd::SetMasterVolume(volume));
    }

    pub fn set_polyphony(&self, max_voices: usize, key_voice_limit: Option<usize>) {
        let _ = self.cmd_tx.send(SoftSynthCmd::SetPolyphony {
            max_voices,
            key_voice_limit,
        });
    }

    pub fn set_adaptive_budget(&self, enabled: bool) {
        let _ = self.cmd_tx.send(SoftSynthCmd::SetAdaptiveBudget(enabled));
    }

    /// 立即清音（Panic）。
    pub fn panic(&self) {
        let _ = self.cmd_tx.send(SoftSynthCmd::Panic);
    }

    /// 在线替换全局音色库（后台线程解析，完成后再在渲染线程原子替换 key map）。
    /// 不重建 CoreMIDI 端口、输出流或渲染线程；旧声部自然收尾，新音符使用新音色库。
    pub fn set_soundfont_paths(&self, paths: Vec<PathBuf>) {
        let generation = self
            .shared
            .sf_generation
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1);
        let _ = self.loader_tx.send(SfLoadCmd::Load { generation, paths });
    }

    /// 停止并同步释放虚拟 MIDI 端口、输出流、渲染线程与合成器资源。
    pub fn stop(&mut self) {
        let Some(join) = self.join.take() else {
            return;
        };
        self.stop.store(true, Ordering::Release);
        if join.join().is_err() {
            self.shared.set_error("软音源线程异常退出".to_string());
        } else if self.shared.state() != SoftSynthState::Error {
            self.shared.set_state(SoftSynthState::Stopped);
        }
    }
}

impl Drop for SoftSynthService {
    fn drop(&mut self) {
        self.stop();
    }
}

#[allow(clippy::too_many_arguments)] // 服务线程需要持有全部资源与通道端点
fn run_service_inner(
    config: SoftSynthConfig,
    shared: Arc<SoftSynthStatusShared>,
    stop: Arc<AtomicBool>,
    cmd_rx: Receiver<SoftSynthCmd>,
    output_mode: SoftSynthOutputMode,
    input: ServiceInput,
    probe: Option<SoftSynthTimingProbe>,
    loader_rx: Receiver<SfLoadCmd>,
    loader_tx: Sender<SfLoadCmd>,
) -> Result<(), String> {
    let port_name = config.port_name.trim().to_string();
    if port_name.is_empty() {
        return Err("MIDI 端口名称不能为空".to_string());
    }

    let (device, sample_rate, buffer_size) = match output_mode {
        SoftSynthOutputMode::SystemDefault => {
            let device = audio_out::default_output_device()
                .ok_or_else(|| "没有可用的输出设备".to_string())?;
            let supported = device.default_format()?;
            let sample_rate = supported.sample_rate.max(1);
            let requested = BufferSize::Fixed(SOFT_SYNTH_BLOCK_FRAMES as u32);
            let buffer_size = crate::spawn::negotiate_buffer_size(requested, device.buffer_range());
            (Some(device), sample_rate, buffer_size)
        }
        SoftSynthOutputMode::Null => (
            None,
            48_000,
            BufferSize::Fixed(SOFT_SYNTH_BLOCK_FRAMES as u32),
        ),
    };
    shared.sample_rate.store(sample_rate, Ordering::Relaxed);

    let mut engine = SoftSynthEngine::new_without_soundfonts(sample_rate, &config, None)?;
    if let Some(probe) = &probe {
        engine.set_timing_probe(Some(probe.clone()));
    }
    // 初始音色库在后台服务线程加载（不在 UI/设备回调中）；失败不退出服务，
    // 端口/输出流继续建立并显示错误，后续全局音色库更新可在线恢复。
    let initial_soundfont_error = engine
        .load_soundfont_paths(&config.soundfont_paths)
        .err()
        .map(|e| format!("加载音色库失败: {e}"));
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }

    let ring_capacity_samples = SOFT_SYNTH_RING_FRAMES * 2;
    let (mut producer, consumer) = rtrb::RingBuffer::<f32>::new(ring_capacity_samples);
    let clock_shared = LiveOutputClockShared::new(sample_rate);
    let mut clock_producer = LiveClockProducer::new(Arc::clone(&clock_shared));

    // 预填 ring 目标帧数：同时推进块时钟，保证后续渲染块输出帧号与回调消费对齐。
    let mut prefill_written = 0usize;
    while prefill_written < SOFT_SYNTH_TARGET_FRAMES {
        let n = (SOFT_SYNTH_TARGET_FRAMES - prefill_written).min(SOFT_SYNTH_BLOCK_FRAMES);
        let _ = clock_producer.begin_block(n);
        for _ in 0..n * 2 {
            if producer.push(0.0).is_err() {
                return Err("软音源输出 ring 初始化失败".to_string());
            }
        }
        prefill_written += n;
    }

    let player = AudioRingPlayer {
        consumer,
        clock: Arc::clone(&clock_shared),
        scheduled_frames: 0,
        shared: Arc::clone(&shared),
    };

    let stream_error = Arc::new(AtomicBool::new(false));
    let stream_error_msg: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let (stream, null_guard): (Option<crate::audio_out::Stream>, Option<NullOutGuard>) =
        match output_mode {
            SoftSynthOutputMode::SystemDefault => {
                let device = device.ok_or_else(|| "没有可用的输出设备".to_string())?;
                let format = OutputFormat {
                    channels: 2,
                    sample_rate,
                };
                let mut cb_player = player;
                let err_flag = Arc::clone(&stream_error);
                let err_msg = Arc::clone(&stream_error_msg);
                let built = device.build_output(
                    format,
                    buffer_size,
                    move |data, timing| cb_player.process(data, timing),
                    move |err| {
                        *err_msg.lock().unwrap_or_else(|e| e.into_inner()) = Some(err.to_string());
                        err_flag.store(true, Ordering::Release);
                    },
                )?;
                (Some(built), None)
            }
            SoftSynthOutputMode::Null => {
                let mut cb_player = player;
                let null_stop = Arc::clone(&stop);
                let block_duration = Duration::from_secs_f64(
                    SOFT_SYNTH_BLOCK_FRAMES as f64 / sample_rate.max(1) as f64,
                );
                let handle = thread::Builder::new()
                    .name("yinhe-soft-synth-out".into())
                    .spawn(move || {
                        let mut buf = vec![0.0f32; SOFT_SYNTH_BLOCK_FRAMES * 2];
                        // 以绝对 deadline 推进：睡眠误差不能逐块累计成时钟漂移；
                        // 逻辑播放时间按固定块步进，不受回调线程唤醒抖动影响。
                        let spin_margin = Duration::from_micros(100);
                        let start = Instant::now();
                        let mut next_deadline = start + block_duration;
                        let mut playback_instant = start + block_duration;
                        while !null_stop.load(Ordering::Acquire) {
                            cb_player.process(
                                &mut buf,
                                OutputTiming {
                                    playback_delay: block_duration,
                                    playback_instant: Some(playback_instant),
                                },
                            );
                            playback_instant += block_duration;
                            let now = Instant::now();
                            if now < next_deadline {
                                let rem = next_deadline - now;
                                if rem > spin_margin {
                                    thread::sleep(rem - spin_margin);
                                }
                                while Instant::now() < next_deadline {
                                    std::hint::spin_loop();
                                }
                            }
                            next_deadline += block_duration;
                            // 严重落后（>1 块）时不补发突发：从当前时刻重新对齐。
                            if next_deadline + block_duration < now {
                                next_deadline = now + block_duration;
                                playback_instant = next_deadline;
                            }
                        }
                    })
                    .map_err(|e| format!("启动软音源输出线程失败: {e}"))?;
                (
                    None,
                    Some(NullOutGuard {
                        stop: Arc::clone(&stop),
                        handle: Some(handle),
                    }),
                )
            }
        };

    // 建立输入队列/虚拟 MIDI 目的端（放在输出设备成功之后，失败时不留下端口）。
    let (_input_guard, rx): (Option<yinhe_midi_io::MidiInputStream>, MidiLiveReceiver) = match input
    {
        ServiceInput::VirtualPort => {
            #[cfg(unix)]
            {
                let (mut tx, rx) = midi_live_queue(SOFT_SYNTH_QUEUE_CAPACITY);
                let shared_cb = Arc::clone(&shared);
                let probe_cb = probe.clone();
                let port = yinhe_midi_io::MidiInputStream::open_virtual_live(
                    &port_name,
                    move |item: &yinhe_midi_io::TimedMidiEvent| {
                        let Some(message) = midi_event_to_message(&item.event) else {
                            return;
                        };
                        if let Some(probe) = &probe_cb {
                            probe.record_arrival(item.timestamp_us, item.instant, message);
                        }
                        shared_cb.received_events.fetch_add(1, Ordering::Relaxed);
                        tx.send(TimedLiveMidiMessage {
                            at: item.instant,
                            message,
                        });
                    },
                )
                .map_err(|e| format!("创建虚拟 MIDI 端口 \"{port_name}\" 失败: {e}"))?;
                (Some(port), rx)
            }
            #[cfg(not(unix))]
            {
                return Err("Yinhe Synth 虚拟 MIDI 端口第一版仅支持 macOS/Unix".to_string());
            }
        }
        #[cfg(test)]
        ServiceInput::ExternalQueue(rx) => (None, rx),
    };
    shared
        .queue_capacity
        .store(rx.stats().capacity, Ordering::Relaxed);
    engine.attach_input_queue(rx);

    // 启动设备输出/空输出线程；预填的 ring 保证启动阶段不欠载。
    if let Some(s) = stream.as_ref() {
        s.play().map_err(|e| format!("启动软音源输出流失败: {e}"))?;
    }
    shared.set_state(SoftSynthState::Running);
    if let Some(error) = initial_soundfont_error {
        shared.set_error(error);
    }

    // 音色库后台加载线程（全局音色库在线切换用）：渲染线程只接收已解析好的 Arc。
    let (sf_result_tx, sf_result_rx) = unbounded::<SfLoadResult>();
    let sf_sample_rate = sample_rate;
    let sf_interpolation = config.interpolation;
    let loader_handle = thread::Builder::new()
        .name("yinhe-soft-synth-sf".into())
        .spawn(move || {
            let mut pending: Option<(u64, Vec<PathBuf>)> = None;
            loop {
                if pending.is_none() {
                    match loader_rx.recv() {
                        Ok(SfLoadCmd::Load { generation, paths }) => {
                            pending = Some((generation, paths));
                        }
                        Ok(SfLoadCmd::Shutdown) | Err(_) => break,
                    }
                }
                let mut shutdown = false;
                while let Ok(cmd) = loader_rx.try_recv() {
                    match cmd {
                        SfLoadCmd::Load { generation, paths } => {
                            pending = Some((generation, paths))
                        }
                        SfLoadCmd::Shutdown => {
                            shutdown = true;
                            break;
                        }
                    }
                }
                if shutdown {
                    break;
                }
                let Some((generation, paths)) = pending.take() else {
                    continue;
                };
                let result = load_soundfont_maps(&paths, sf_sample_rate, sf_interpolation);
                if sf_result_tx
                    .send(SfLoadResult { generation, result })
                    .is_err()
                {
                    break;
                }
            }
        })
        .map_err(|e| format!("启动软音源音色库线程失败: {e}"))?;
    let _loader_guard = LoaderGuard {
        tx: loader_tx,
        handle: Some(loader_handle),
    };

    let mut rendered_blocks = 0u64;
    let mut applied_input_latency = 0u32;
    let mut loop_result: Result<(), String> = Ok(());
    while !stop.load(Ordering::Acquire) {
        if stream_error.load(Ordering::Acquire) {
            let msg = stream_error_msg
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .unwrap_or_else(|| "输出设备流中断".to_string());
            loop_result = Err(format!("音频输出设备错误: {msg}"));
            break;
        }
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                SoftSynthCmd::SetMasterVolume(v) => engine.set_master_volume(v),
                SoftSynthCmd::SetPolyphony {
                    max_voices,
                    key_voice_limit,
                } => engine.set_polyphony(max_voices, key_voice_limit),
                SoftSynthCmd::SetAdaptiveBudget(enabled) => engine.set_adaptive_budget(enabled),
                SoftSynthCmd::Panic => engine.panic(),
            }
        }
        while let Ok(sf_result) = sf_result_rx.try_recv() {
            let current = shared.sf_generation.load(Ordering::Acquire);
            if sf_result.generation != current {
                continue;
            }
            match sf_result.result {
                Ok(maps) => {
                    engine.install_key_map_arc(maps);
                    shared.clear_error();
                    shared
                        .soundfont_generation
                        .store(sf_result.generation, Ordering::Release);
                    yinhe_synth::sweep_key_map_cache();
                }
                Err(e) => {
                    shared.set_error_keep_state(format!("加载音色库失败: {e}"));
                }
            }
        }
        let free_samples = producer.slots();
        let occupied_samples = ring_capacity_samples.saturating_sub(free_samples);
        let occupied_frames = occupied_samples / 2;
        if occupied_frames + SOFT_SYNTH_BLOCK_FRAMES > SOFT_SYNTH_TARGET_FRAMES {
            thread::sleep(Duration::from_millis(1));
            continue;
        }
        // 固定延迟补偿：覆盖 ring 预渲染目标 + 块长 + 设备播放延迟，
        // 事件落在尚未渲染的块中，跨批次保持绝对输出时间轴而不是逐批平移。
        let playback_delay_frames = clock_shared
            .max_playback_delay_frames(sample_rate)
            .max(SOFT_SYNTH_BLOCK_FRAMES as u32);
        // 最坏等待到下一次渲染 = max(输出回调消费帧数, 渲染块长)，
        // 设备回调缓冲可能大于 256 帧（例如 512）。
        let render_step = clock_shared
            .max_callback_frames()
            .max(SOFT_SYNTH_BLOCK_FRAMES as u32);
        let input_latency = (SOFT_SYNTH_TARGET_FRAMES as u32)
            .saturating_add(render_step)
            .saturating_add(playback_delay_frames);
        shared
            .input_latency_frames
            .store(input_latency, Ordering::Relaxed);
        shared
            .output_callback_frames
            .store(clock_shared.max_callback_frames(), Ordering::Relaxed);
        shared
            .output_playback_delay_frames
            .store(playback_delay_frames, Ordering::Relaxed);
        if input_latency != applied_input_latency {
            engine.set_input_latency_frames(input_latency);
            applied_input_latency = input_latency;
        }
        let headroom = (occupied_frames as f32 / SOFT_SYNTH_TARGET_FRAMES as f32).clamp(0.0, 1.0);
        let clock = clock_producer.begin_block(SOFT_SYNTH_BLOCK_FRAMES);
        engine.set_block_clock(clock);
        let render_start = Instant::now();
        #[cfg(feature = "tracy")]
        let render_span = tracy_client::span!("SoftSynth::RenderBlock");
        let out = engine.render_block(SOFT_SYNTH_BLOCK_FRAMES, headroom);
        #[cfg(feature = "tracy")]
        drop(render_span);
        let render_ns = render_start.elapsed().as_nanos() as u64;
        if let Some(probe) = &probe {
            probe.record_render(
                clock.block_frame,
                SOFT_SYNTH_BLOCK_FRAMES as u32,
                occupied_frames as u32,
                headroom,
                render_ns,
            );
            probe.record_pcm(clock.block_frame, out);
        }
        #[cfg(feature = "tracy")]
        let push_span = tracy_client::span!("SoftSynth::PushRing");
        for &sample in out {
            while producer.push(sample).is_err() {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                thread::yield_now();
            }
        }
        #[cfg(feature = "tracy")]
        drop(push_span);
        rendered_blocks = rendered_blocks.saturating_add(1);
        publish_status(&shared, &engine, rendered_blocks);
    }

    if loop_result.is_err() {
        stop.store(true, Ordering::Release);
    }
    if let Some(s) = stream.as_ref() {
        let _ = s.pause();
    }
    drop(stream);
    drop(engine);
    drop(_input_guard);
    drop(null_guard);
    loop_result
}

fn publish_status(shared: &SoftSynthStatusShared, engine: &SoftSynthEngine, rendered_blocks: u64) {
    let stats = engine.synth.voice_stats();
    shared.active_voices.store(stats.active, Ordering::Relaxed);
    shared.fading_voices.store(stats.fading, Ordering::Relaxed);
    shared
        .effective_voice_budget
        .store(engine.synth.effective_voice_budget(), Ordering::Relaxed);
    if let Some(queue) = engine.synth.queue_stats() {
        shared
            .queue_capacity
            .store(queue.capacity, Ordering::Relaxed);
        shared
            .queue_occupancy
            .store(queue.occupancy, Ordering::Relaxed);
        shared
            .queue_peak
            .store(queue.peak_occupancy, Ordering::Relaxed);
        shared
            .dropped_total
            .store(queue.dropped_total, Ordering::Relaxed);
    }
    let sched = engine.synth.schedule_stats();
    shared
        .scheduled_events
        .store(sched.scheduled_events, Ordering::Relaxed);
    shared
        .late_events
        .store(sched.late_events, Ordering::Relaxed);
    shared
        .late_max_frames
        .store(sched.late_max_frames, Ordering::Relaxed);
    shared
        .pending_peak
        .store(sched.pending_peak, Ordering::Relaxed);
    shared
        .overflow_count
        .store(engine.synth.overflow_count(), Ordering::Relaxed);
    shared
        .panic_count
        .store(engine.synth.panic_count(), Ordering::Relaxed);
    shared
        .rendered_blocks
        .store(rendered_blocks, Ordering::Relaxed);
    let peak = engine.last_peak();
    shared
        .output_peak_bits
        .store(peak.to_bits(), Ordering::Relaxed);
    shared
        .output_peak_max_bits
        .fetch_max(engine.peak_max().max(0.0).to_bits(), Ordering::Relaxed);
    shared.output_safety.store_render(engine.output_safety());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::AudioEngine;
    use crate::live_queue::midi_live_queue;
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    static NEXT_PORT: AtomicUsize = AtomicUsize::new(0);

    fn write_tone(dir: &std::path::Path, sr: u32) -> PathBuf {
        write_tone_named(dir, "tone", "tone.sfz", sr, 440.0)
    }

    fn write_tone_named(
        dir: &std::path::Path,
        wav_stem: &str,
        sfz_name: &str,
        sr: u32,
        freq: f32,
    ) -> PathBuf {
        let wav = dir.join(format!("{wav_stem}.wav"));
        let sfz = dir.join(sfz_name);
        let frames = (sr as usize).min(9_600);
        let left: Vec<f32> = (0..frames)
            .map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / sr as f32).sin() * 0.5)
            .collect();
        let right: Vec<f32> = (0..frames)
            .map(|i| (2.0 * std::f32::consts::PI * freq * 1.5 * i as f32 / sr as f32).sin() * 0.4)
            .collect();
        std::fs::write(
            &wav,
            crate::audio_source::encode_wav_bytes(&left, &right, sr).expect("wav"),
        )
        .expect("write wav");
        std::fs::write(
            &sfz,
            format!(
                "<region>\nsample={wav_stem}.wav loop_mode=loop_continuous\nloop_start=0\nloop_end=4000\nampeg_release=0.03\n"
            ),
        )
        .expect("write sfz");
        sfz
    }

    fn test_config(sfz: &std::path::Path, port_name: &str) -> SoftSynthConfig {
        SoftSynthConfig {
            port_name: port_name.to_string(),
            soundfont_paths: vec![sfz.to_path_buf()],
            master_volume: 0.7,
            max_voices: 2048,
            key_voice_limit: Some(4),
            adaptive_budget: false,
            interpolation: Interpolation::Linear.code(),
        }
    }

    fn wait_until(
        service: &SoftSynthService,
        mut predicate: impl FnMut(&SoftSynthStatus) -> bool,
        timeout: Duration,
    ) -> SoftSynthStatus {
        let deadline = Instant::now() + timeout;
        loop {
            let status = service.status();
            if predicate(&status) {
                return status;
            }
            assert!(Instant::now() < deadline, "等待软音源状态超时: {status:?}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn send_note(tx: &mut crate::live_queue::MidiLiveSender, channel: u8, key: u8, velocity: u8) {
        tx.send(TimedLiveMidiMessage {
            at: Instant::now(),
            message: MidiInputMessage::NoteOn {
                channel,
                key,
                velocity,
            },
        });
    }

    #[test]
    fn engine_renders_16_channels_program_cc_pitch_bend_sustain_and_velocity() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sfz = write_tone(dir.path(), 48_000);
        let config = test_config(&sfz, "test");
        let mut engine = SoftSynthEngine::new(48_000, &config, None).expect("engine");
        let (mut tx, rx) = midi_live_queue(1024);
        engine.attach_input_queue(rx);
        let at = Instant::now();
        for ch in 0..16u8 {
            tx.send(TimedLiveMidiMessage {
                at,
                message: MidiInputMessage::ProgramChange {
                    channel: ch,
                    program: 0,
                },
            });
            tx.send(TimedLiveMidiMessage {
                at,
                message: MidiInputMessage::ControlChange {
                    channel: ch,
                    controller: 7,
                    value: 100,
                },
            });
            tx.send(TimedLiveMidiMessage {
                at,
                message: MidiInputMessage::NoteOn {
                    channel: ch,
                    key: 60 + (ch % 12),
                    velocity: 100,
                },
            });
        }
        let mut peak = 0.0f32;
        for _ in 0..12 {
            let out = engine.render_block(256, 0.5);
            assert!(out.iter().all(|v| v.is_finite()));
            peak = peak.max(engine.last_peak());
        }
        assert!(peak > 1e-3, "16 通道应产生非静音 PCM，peak={peak}");
        assert!(engine.synth.active_voices() >= 16);
        assert!(engine.output_safety().muted_blocks == 0);

        // 弯音不影响有限性；延音踏板保持 NoteOff 后的声部。
        tx.send(TimedLiveMidiMessage {
            at: Instant::now(),
            message: MidiInputMessage::ControlChange {
                channel: 0,
                controller: 64,
                value: 127,
            },
        });
        tx.send(TimedLiveMidiMessage {
            at: Instant::now(),
            message: MidiInputMessage::PitchBend {
                channel: 0,
                value: 12_000,
            },
        });
        tx.send(TimedLiveMidiMessage {
            at: Instant::now(),
            message: MidiInputMessage::NoteOff {
                channel: 0,
                key: 60,
            },
        });
        for _ in 0..4 {
            let out = engine.render_block(256, 0.5);
            assert!(out.iter().all(|v| v.is_finite()));
        }
        let held = engine.synth.active_voices();
        tx.send(TimedLiveMidiMessage {
            at: Instant::now(),
            message: MidiInputMessage::ControlChange {
                channel: 0,
                controller: 64,
                value: 0,
            },
        });
        for _ in 0..30 {
            let _ = engine.render_block(256, 0.5);
        }
        assert!(
            engine.synth.active_voices() < held,
            "松开踏板后声部应释放：held={held} now={}",
            engine.synth.active_voices()
        );

        // Panic 清音后可恢复。
        engine.panic();
        assert_eq!(engine.synth.active_voices(), 0);
        let (mut tx2, rx2) = midi_live_queue(1024);
        engine.synth.attach_input_queue(rx2);
        send_note(&mut tx2, 0, 60, 120);
        let out = engine.render_block(256, 0.5);
        assert!(out.iter().all(|v| v.is_finite()));
        assert!(engine.last_peak() > 1e-3, "Panic 后新音符应恢复发声");
        assert!(engine.output_safety().muted_blocks == 0);
    }

    #[test]
    fn engine_velocity_affects_amplitude() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sfz = write_tone(dir.path(), 48_000);
        let render = |velocity: u8| -> f32 {
            let cfg = test_config(&sfz, "vel");
            let mut engine = SoftSynthEngine::new(48_000, &cfg, None).expect("engine");
            let (mut tx, rx) = midi_live_queue(16);
            engine.attach_input_queue(rx);
            send_note(&mut tx, 0, 60, velocity);
            let mut peak = 0.0f32;
            for _ in 0..8 {
                let out = engine.render_block(256, 0.5);
                assert!(out.iter().all(|v| v.is_finite()));
                peak = peak.max(engine.last_peak());
            }
            peak
        };
        let loud = render(127);
        let soft = render(20);
        assert!(loud > soft * 1.2, "重音应比弱音更响：{loud} vs {soft}");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn service_virtual_port_end_to_end_with_null_output() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sfz = write_tone(dir.path(), 48_000);
        let id = NEXT_PORT.fetch_add(1, Ordering::Relaxed);
        let port_name = format!("Yinhe Synth Test {}-{id}", std::process::id());
        let config = test_config(&sfz, &port_name);
        let mut service = SoftSynthService::start_with_output(config, SoftSynthOutputMode::Null)
            .expect("start service");
        let status = wait_until(
            &service,
            |s| s.state == SoftSynthState::Running,
            Duration::from_secs(5),
        );
        assert_eq!(status.port_name, port_name);
        assert_eq!(status.sample_rate, 48_000);
        assert!(status.is_clean(), "正常启动不应触发安全防线：{status:?}");

        // 通过真实 CoreMIDI 虚拟目的端发送（midir 输出连接端口名）。
        let mut conn = connect_sender(&port_name);
        let deadline = Instant::now() + Duration::from_secs(5);
        while service.status().rendered_blocks < 2 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        conn.send(&[0x90, 60, 110]).expect("NoteOn");
        let status = wait_until(
            &service,
            |s| s.received_events > 0 && s.active_voices > 0 && s.output_peak_max > 1e-4,
            Duration::from_secs(5),
        );
        assert!(status.dropped_total == 0);
        assert!(
            status.output_safety.is_clean(),
            "正常音符不得触发输出安全静音：{status:?}"
        );
        assert!(
            status.output_peak_max <= 0.96,
            "限幅后输出峰值应受控：{}",
            status.output_peak_max
        );

        // Panic 后立即可恢复。
        service.panic();
        let status = wait_until(&service, |s| s.active_voices == 0, Duration::from_secs(3));
        assert!(status.panic_count >= 1);
        conn.send(&[0x90, 64, 100]).expect("NoteOn after panic");
        let status = wait_until(&service, |s| s.active_voices > 0, Duration::from_secs(3));
        assert!(status.output_safety.is_clean());
        conn.send(&[0x80, 64, 0]).expect("NoteOff");
        wait_until(&service, |s| s.active_voices == 0, Duration::from_secs(3));
        // 外部发送端断开/重连后虚拟目的端仍在，不丢新连接的消息。
        drop(conn);
        let mut conn2 = connect_sender(&port_name);
        conn2.send(&[0x90, 67, 90]).expect("NoteOn after reconnect");
        let status = wait_until(&service, |s| s.active_voices > 0, Duration::from_secs(3));
        assert!(status.output_safety.is_clean());
        service.stop();
        assert_eq!(service.status().state, SoftSynthState::Stopped);

        // 停止后端口已释放：同名端口可再次启动。
        let config = test_config(&sfz, &port_name);
        let mut service2 = SoftSynthService::start_with_output(config, SoftSynthOutputMode::Null)
            .expect("restart");
        wait_until(
            &service2,
            |s| s.state == SoftSynthState::Running,
            Duration::from_secs(5),
        );
        service2.stop();
    }

    #[cfg(target_os = "macos")]
    fn connect_sender(port_name: &str) -> midir::MidiOutputConnection {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let output = midir::MidiOutput::new("yinhe-soft-synth-test-out").expect("midi out");
            let port = output
                .ports()
                .into_iter()
                .find(|p| output.port_name(p).ok().as_deref() == Some(port_name));
            if let Some(port) = port
                && let Ok(conn) = output.connect(&port, "yinhe-soft-synth-test")
            {
                return conn;
            }
            assert!(
                Instant::now() < deadline,
                "找不到虚拟 MIDI 目的端 {port_name}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn service_reports_invalid_config_errors() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut cfg = test_config(&dir.path().join("missing.sfz"), "Yinhe Synth Err");
        let (_tx, rx) = midi_live_queue(16);
        let mut service =
            SoftSynthService::start_with_queue_for_test(cfg.clone(), SoftSynthOutputMode::Null, rx)
                .expect("start");
        let status = wait_until(
            &service,
            |s| s.state == SoftSynthState::Error && s.error.is_some(),
            Duration::from_secs(3),
        );
        assert!(
            status
                .error
                .as_deref()
                .is_some_and(|e| e.contains("找不到音色库")),
            "错误信息应说明缺失音色库：{status:?}"
        );
        service.stop();

        let sfz = write_tone(dir.path(), 48_000);
        cfg = test_config(&sfz, "   ");
        let (_tx, rx) = midi_live_queue(16);
        let mut service =
            SoftSynthService::start_with_queue_for_test(cfg, SoftSynthOutputMode::Null, rx)
                .expect("start");
        let status = wait_until(
            &service,
            |s| s.state == SoftSynthState::Error,
            Duration::from_secs(3),
        );
        assert!(
            status
                .error
                .as_deref()
                .is_some_and(|e| e.contains("端口名称")),
            "空端口名应报错：{status:?}"
        );
        service.stop();
    }

    #[test]
    fn service_overflow_and_panic_recover_with_external_queue() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sfz = write_tone(dir.path(), 48_000);
        let config = test_config(&sfz, "overflow");
        let (mut tx, rx) = midi_live_queue(16);
        let service =
            SoftSynthService::start_with_queue_for_test(config, SoftSynthOutputMode::Null, rx)
                .expect("start");
        wait_until(
            &service,
            |s| s.state == SoftSynthState::Running,
            Duration::from_secs(5),
        );
        // 同一瞬间塞满小队列：触发丢弃/溢出复位，不产生异常输出。
        let at = Instant::now();
        for i in 0..64u8 {
            tx.send(TimedLiveMidiMessage {
                at,
                message: MidiInputMessage::NoteOn {
                    channel: 0,
                    key: 48 + i % 12,
                    velocity: 100,
                },
            });
        }
        let status = wait_until(
            &service,
            |s| s.overflow_count > 0 && s.rendered_blocks > 2,
            Duration::from_secs(5),
        );
        assert!(status.dropped_total > 0);
        assert!(status.panic_count > 0);
        assert!(status.output_safety.is_clean(), "溢出后不应输出异常样本");
        // 溢出复位后新音符仍能正常发声。
        send_note(&mut tx, 0, 60, 100);
        let status = wait_until(
            &service,
            |s| s.active_voices > 0 && s.output_peak_max > 1e-4,
            Duration::from_secs(3),
        );
        assert!(status.output_safety.is_clean());
        service.panic();
        let status = wait_until(&service, |s| s.active_voices == 0, Duration::from_secs(3));
        assert!(status.panic_count >= 2);
    }

    #[test]
    fn engine_output_guard_silences_abnormal_peak_and_non_finite() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sfz = write_tone(dir.path(), 48_000);
        let cfg = test_config(&sfz, "guard");
        let mut engine = SoftSynthEngine::new(48_000, &cfg, None).expect("engine");
        let frames = 256usize;
        engine.interleaved.resize(frames * 2, 0.0);

        // 溢出级有限尖峰（旧版 +318 dB 量级）：整块静音并记异常样本。
        engine.interleaved[..frames * 2].fill(8.5e15);
        engine.process_final_output(frames);
        assert!(engine.interleaved[..frames * 2].iter().all(|&v| v == 0.0));
        let safety = engine.output_safety();
        assert_eq!(safety.muted_blocks, 1);
        assert_eq!(safety.abnormal_samples, (frames * 2) as u64);
        assert_eq!(safety.non_finite_samples, 0);

        // NaN/Inf 块同样整块静音。
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            engine.interleaved[..frames * 2].fill(bad);
            engine.process_final_output(frames);
            assert!(engine.interleaved[..frames * 2].iter().all(|&v| v == 0.0));
        }
        let safety = engine.output_safety();
        assert_eq!(safety.muted_blocks, 4);
        assert_eq!(safety.non_finite_samples, (frames * 2 * 3) as u64);

        // 干净块不被改变（不 clamp/不降增益）：跳过 3ms 前瞻延迟后保持原幅度。
        for _ in 0..3 {
            engine.interleaved[..frames * 2].fill(0.25);
            engine.process_final_output(frames);
        }
        assert!(
            engine.interleaved[..frames * 2]
                .iter()
                .all(|v| v.is_finite())
        );
        assert!(
            engine.interleaved[..frames * 2]
                .iter()
                .all(|&v| (v - 0.25).abs() < 1e-5),
            "正常块不得被改变幅度"
        );
        assert_eq!(engine.output_safety().muted_blocks, 4);
    }

    fn project_engine(sr: u32, sfz: &std::path::Path) -> AudioEngine {
        use crate::spawn::AudioCommand;
        use yinhe_core::NoteEvent;
        use yinhe_editor_core::document::Document;
        let mut doc = Document::empty_new_project();
        let layout = crate::spawn::channels_for_model(&doc.data.model);
        let mut engine = AudioEngine::new(sr, layout);
        engine.handle_command(AudioCommand::LoadModel {
            model: Arc::clone(&doc.data.model),
        });
        engine
            .synth
            .cpu_synth
            .load_dense_soundfonts(0, &[sfz.to_path_buf()])
            .expect("load project tone");
        let params = yinhe_editor_core::engine_mixer_params(
            &doc.mixer,
            yinhe_editor_core::profile::Profile::BlackMidi,
        );
        engine.set_mixer_params(params);
        engine.sync_track_lc_routing();
        let action = doc
            .add_note(
                1,
                NoteEvent {
                    start_tick: 0,
                    end_tick: 480,
                    key: 60,
                    velocity: 100,
                    id: 0,
                },
            )
            .expect("add note");
        doc.push_undo(action, "add", doc.capture_snapshot());
        doc.data.bump_revision();
        let (audio_model, yin_model, duration) =
            crate::prepare_model::prepare_notes(&doc.data.model, sr);
        engine.apply_notes_only(audio_model, yin_model, duration);
        engine.handle_command(AudioCommand::Play { from_sample: 0 });
        engine
    }

    fn project_render(sr: u32, sfz: &std::path::Path) -> Vec<f32> {
        let mut engine = project_engine(sr, sfz);
        let mut out = vec![0.0f32; 512 * 2];
        let mut wave = Vec::new();
        for _ in 0..4 {
            engine.render(&mut out);
            wave.extend_from_slice(&out);
        }
        assert!(wave.iter().all(|v| v.is_finite()));
        assert!(engine.output_safety().muted_blocks == 0);
        wave
    }

    fn project_export_samples(sr: u32, sfz: &std::path::Path, path: &std::path::Path) -> Vec<f32> {
        use crate::export::{ExportJob, ExportProgress, WavBitDepth};
        use std::sync::atomic::AtomicBool;
        let mut engine = project_engine(sr, sfz);
        let main_duration = engine.duration_samples().max(512);
        let progress = ExportProgress::new();
        let cancel = Arc::new(AtomicBool::new(false));
        let pause = Arc::new(AtomicBool::new(false));
        let mut job = ExportJob::new(
            path,
            WavBitDepth::Bit32Float,
            sr,
            main_duration,
            512,
            Arc::clone(&progress),
            cancel,
            pause,
        )
        .expect("export job");
        let mut steps = 0u32;
        while job.step(&mut engine).expect("export step") {
            steps += 1;
            assert!(steps < 500, "导出未收敛");
        }
        job.finalize().expect("finalize");
        let mut reader = hound::WavReader::open(path).expect("open wav");
        reader
            .samples::<f32>()
            .map(|s| s.expect("sample"))
            .collect()
    }

    #[test]
    fn project_render_and_export_are_isolated_from_soft_synth() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sfz = write_tone(dir.path(), 48_000);
        let baseline_wave = project_render(48_000, &sfz);
        let baseline_path = dir.path().join("baseline.wav");
        let baseline_export = project_export_samples(48_000, &sfz, &baseline_path);

        // 启动独立软音源并持续发声，同时重新渲染/导出工程。
        let cfg = test_config(&sfz, "isolation");
        let (mut tx, rx) = midi_live_queue(1024);
        let mut service =
            SoftSynthService::start_with_queue_for_test(cfg, SoftSynthOutputMode::Null, rx)
                .expect("start");
        wait_until(
            &service,
            |s| s.state == SoftSynthState::Running,
            Duration::from_secs(5),
        );
        send_note(&mut tx, 0, 60, 110);
        let status = wait_until(
            &service,
            |s| s.active_voices > 0 && s.output_peak_max > 1e-4,
            Duration::from_secs(3),
        );
        assert!(status.output_safety.is_clean());

        let active_wave = project_render(48_000, &sfz);
        assert_eq!(
            active_wave, baseline_wave,
            "软音源发声时工程实时渲染不得被污染"
        );
        let active_path = dir.path().join("active.wav");
        let active_export = project_export_samples(48_000, &sfz, &active_path);
        assert_eq!(active_export, baseline_export, "外部 MIDI 不得进入工程导出");
        service.stop();
    }

    #[test]
    fn service_runtime_commands_apply_without_restart() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sfz = write_tone(dir.path(), 48_000);
        let config = test_config(&sfz, "runtime");
        let (mut tx, rx) = midi_live_queue(1024);
        let mut service =
            SoftSynthService::start_with_queue_for_test(config, SoftSynthOutputMode::Null, rx)
                .expect("start");
        let started = wait_until(
            &service,
            |s| s.state == SoftSynthState::Running,
            Duration::from_secs(5),
        );
        assert_eq!(started.effective_voice_budget, 2048);
        send_note(&mut tx, 0, 60, 100);
        wait_until(
            &service,
            |s| s.active_voices > 0 && s.output_peak > 1e-4,
            Duration::from_secs(3),
        );

        // 主音量降为 0：持续声部仍在，但输出块静音（不重启服务）。
        service.set_master_volume(0.0);
        wait_until(
            &service,
            |s| s.active_voices > 0 && s.output_peak == 0.0,
            Duration::from_secs(3),
        );
        service.set_master_volume(0.7);
        wait_until(&service, |s| s.output_peak > 1e-4, Duration::from_secs(3));

        // 复音/自适应更新通过命令通道生效，服务不重启。
        service.set_polyphony(64, Some(1));
        wait_until(
            &service,
            |s| s.effective_voice_budget == 64,
            Duration::from_secs(3),
        );
        service.set_adaptive_budget(true);
        thread::sleep(Duration::from_millis(30));
        let status = service.status();
        assert_eq!(status.state, SoftSynthState::Running);
        assert!(status.output_safety.is_clean());
        service.stop();
    }

    #[test]
    fn engine_multi_soundfont_priority_and_empty_list() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = write_tone_named(dir.path(), "a", "a.sfz", 48_000, 220.0);
        let b = write_tone_named(dir.path(), "b", "b.sfz", 48_000, 880.0);
        let render = |paths: Vec<PathBuf>| -> Vec<f32> {
            let mut cfg = test_config(&a, "priority");
            cfg.soundfont_paths = paths;
            let mut engine = SoftSynthEngine::new(48_000, &cfg, None).expect("engine");
            let (mut tx, rx) = midi_live_queue(16);
            engine.attach_input_queue(rx);
            send_note(&mut tx, 0, 60, 100);
            let mut out = Vec::new();
            for _ in 0..4 {
                out.extend_from_slice(engine.render_block(256, 0.5));
            }
            out
        };
        let first_only = render(vec![a.clone()]);
        let first_then_second = render(vec![a.clone(), b.clone()]);
        assert_eq!(
            first_then_second, first_only,
            "同 bank/preset 先加载的音色库应优先，完整列表顺序保持一致"
        );
        let second_first = render(vec![b.clone(), a.clone()]);
        assert_ne!(
            second_first, first_only,
            "调换顺序后优先级应跟随全局列表顺序变化"
        );

        let mut cfg = test_config(&a, "empty");
        cfg.soundfont_paths = Vec::new();
        let mut engine = SoftSynthEngine::new(48_000, &cfg, None).expect("empty engine");
        let (mut tx, rx) = midi_live_queue(16);
        engine.attach_input_queue(rx);
        send_note(&mut tx, 0, 60, 100);
        for _ in 0..4 {
            let out = engine.render_block(256, 0.5);
            assert!(out.iter().all(|&v| v == 0.0));
            assert!(out.iter().all(|v| v.is_finite()));
        }
        assert_eq!(engine.synth.active_voices(), 0);
    }

    #[test]
    fn service_empty_global_soundfont_list_runs_silently() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sfz = write_tone(dir.path(), 48_000);
        let mut cfg = test_config(&sfz, "empty-service");
        cfg.soundfont_paths = Vec::new();
        let (mut tx, rx) = midi_live_queue(1024);
        let mut service =
            SoftSynthService::start_with_queue_for_test(cfg, SoftSynthOutputMode::Null, rx)
                .expect("start");
        let status = wait_until(
            &service,
            |s| s.state == SoftSynthState::Running && s.rendered_blocks >= 2,
            Duration::from_secs(5),
        );
        assert!(status.error.is_none());
        assert!(status.is_clean());
        send_note(&mut tx, 0, 60, 100);
        thread::sleep(Duration::from_millis(80));
        let status = service.status();
        assert_eq!(status.active_voices, 0, "空音色库列表应保持静音但服务运行");
        assert!(status.is_clean());
        service.stop();
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn service_online_soundfont_update_keeps_port_and_recovers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sfz1 = write_tone_named(dir.path(), "one", "one.sfz", 48_000, 330.0);
        let sfz2 = write_tone_named(dir.path(), "two", "two.sfz", 48_000, 550.0);
        let missing = dir.path().join("missing.sfz");
        let id = NEXT_PORT.fetch_add(1, Ordering::Relaxed);
        let port_name = format!("Yinhe Synth Update {}-{id}", std::process::id());
        let cfg = test_config(&sfz1, &port_name);
        let mut service =
            SoftSynthService::start_with_output(cfg, SoftSynthOutputMode::Null).expect("start");
        let status = wait_until(
            &service,
            |s| s.state == SoftSynthState::Running && s.rendered_blocks >= 2,
            Duration::from_secs(5),
        );
        assert_eq!(status.soundfont_generation, 0);
        let mut conn = connect_sender(&port_name);
        conn.send(&[0x90, 60, 100]).expect("initial NoteOn");
        wait_until(
            &service,
            |s| s.active_voices > 0 && s.output_peak > 1e-4,
            Duration::from_secs(3),
        );

        // 在线切换到缺失文件：端口不断，保留旧音色并报告错误。
        service.set_soundfont_paths(vec![missing]);
        let status = wait_until(
            &service,
            |s| {
                s.error
                    .as_deref()
                    .is_some_and(|e| e.contains("找不到音色库"))
            },
            Duration::from_secs(3),
        );
        assert_eq!(status.state, SoftSynthState::Running);
        assert_eq!(status.port_name, port_name);
        assert_eq!(status.soundfont_generation, 0, "失败更新不应替换旧音色");
        service.panic();
        wait_until(&service, |s| s.active_voices == 0, Duration::from_secs(3));
        conn.send(&[0x90, 60, 100]).expect("old map NoteOn");
        wait_until(&service, |s| s.active_voices > 0, Duration::from_secs(3));

        // 在线切到新音色库（同一端口/发送连接）：成功后清错误并生效。
        service.set_soundfont_paths(vec![sfz2.clone()]);
        let status = wait_until(
            &service,
            |s| s.soundfont_generation == 2 && s.error.is_none(),
            Duration::from_secs(5),
        );
        assert_eq!(status.state, SoftSynthState::Running);
        service.panic();
        wait_until(&service, |s| s.active_voices == 0, Duration::from_secs(3));
        let before = service.status().received_events;
        conn.send(&[0x90, 60, 100]).expect("new map NoteOn");
        let status = wait_until(
            &service,
            |s| s.received_events > before && s.active_voices > 0 && s.output_peak > 1e-4,
            Duration::from_secs(3),
        );
        assert!(status.is_clean());
        conn.send(&[0x80, 60, 0]).expect("NoteOff");
        service.stop();
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn service_online_empty_soundfont_list_clears_mapping() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sfz = write_tone(dir.path(), 48_000);
        let id = NEXT_PORT.fetch_add(1, Ordering::Relaxed);
        let port_name = format!("Yinhe Synth Clear {}-{id}", std::process::id());
        let cfg = test_config(&sfz, &port_name);
        let mut service =
            SoftSynthService::start_with_output(cfg, SoftSynthOutputMode::Null).expect("start");
        wait_until(
            &service,
            |s| s.state == SoftSynthState::Running,
            Duration::from_secs(5),
        );
        let mut conn = connect_sender(&port_name);
        service.set_soundfont_paths(Vec::new());
        let status = wait_until(
            &service,
            |s| s.soundfont_generation == 1 && s.error.is_none(),
            Duration::from_secs(5),
        );
        assert!(status.is_clean());
        service.panic();
        wait_until(&service, |s| s.active_voices == 0, Duration::from_secs(3));
        conn.send(&[0x90, 60, 100]).expect("NoteOn with empty map");
        let deadline = Instant::now() + Duration::from_millis(120);
        while Instant::now() < deadline {
            let status = service.status();
            assert_eq!(status.active_voices, 0, "清空映射后新音符不应创建声部");
            assert!(status.is_clean());
            thread::sleep(Duration::from_millis(5));
        }
        service.stop();
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn service_repeated_start_stop_releases_resources() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sfz = write_tone(dir.path(), 48_000);
        let port = format!("Yinhe Synth Cycle {}", std::process::id());
        for _ in 0..3 {
            let config = test_config(&sfz, &port);
            let mut service =
                SoftSynthService::start_with_output(config, SoftSynthOutputMode::Null)
                    .expect("start");
            wait_until(
                &service,
                |s| s.state == SoftSynthState::Running,
                Duration::from_secs(5),
            );
            service.stop();
            assert_eq!(service.status().state, SoftSynthState::Stopped);
        }
    }
}
