use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use yinhe_dsp::dsp::limiter::VolumeLimiter;
use yinhe_types::Interpolation;

use crate::export::ExportJob;
use crate::freeze::FreezeJob;

use crate::audio_ring::AudioRingProducer;
use crate::diagnostics::VoiceDiagnosticsShared;
use crate::engine::AudioEngine;
use crate::live_timeline::{LiveClockProducer, LiveOutputClockShared};
use crate::spawn::{AmMuteMap, AudioCommand, TrackMasks, WorkerCmd, WorkerResult};

mod commands;
mod export;
mod freeze;
mod worker;

const STEREO_CHANNELS: usize = 2;
/// 暂停淡出/恢复淡入时长（帧）：10ms。直接停渲染会让 ring 里的预渲染音频
/// 播完后与静音形成阶跃（"滋"）；恢复/seek 后从静音跳到任意相位同样有阶跃。
fn pause_fade_frames(sample_rate: u32) -> usize {
    (sample_rate as usize / 100).max(1)
}
const RENDER_CHUNK_FRAMES: usize = 512;

// 引擎任何路径的块长都不得超过 MAX_ENGINE_BLOCK_FRAMES（插件激活值依据）。
const _: () = assert!(RENDER_CHUNK_FRAMES <= crate::engine::MAX_ENGINE_BLOCK_FRAMES);
pub(crate) const TARGET_BUFFER_FRAMES: usize = 4096;
/// 预览激活时的 ring 目标（帧数）：降低输出延迟（≈10ms @48k）。
/// 安卓：MIUI 等 ROM 对后台线程调度抖动大（线程 sleep 实际延迟可达 10ms+），
/// 10ms 缓冲极易欠载 → 声音卡顿。放大到 4096 帧（≈85ms）换取稳定性，
/// 预览延迟增加但不再断音。桌面保持 10ms 低延迟。
/// 鸿蒙的 OHAudio 回调线程同样是普通线程，沿用移动端取值。
#[cfg(any(target_os = "android", target_env = "ohos"))]
const PREVIEW_TARGET_FRAMES: usize = 4096;
#[cfg(all(not(target_os = "android"), not(target_env = "ohos")))]
const PREVIEW_TARGET_FRAMES: usize = 512;
const WAKE_SLEEP: Duration = Duration::from_millis(1);
/// 尾音静音判定（约 -100 dBFS）：低于此值连续若干块即认为尾音结束。
const TAIL_SILENCE_PEAK: f32 = 1e-5;
const TAIL_SILENCE_BLOCKS: u32 = 4;

/// 合并一批传输命令：只把**连续**的 `Seek` 折叠成最后一个（绝对位置，
/// 中间值没有渲染意义）；其余命令保序。Play/Pause/Stop 不与 Seek 跨类合并。
fn merge_transport_batch(batch: Vec<AudioCommand>) -> Vec<AudioCommand> {
    let mut merged: Vec<AudioCommand> = Vec::with_capacity(batch.len());
    for cmd in batch {
        match (merged.last_mut(), cmd) {
            (Some(AudioCommand::Seek { sample: prev }), AudioCommand::Seek { sample }) => {
                *prev = sample;
            }
            (_, cmd) => merged.push(cmd),
        }
    }
    merged
}

/// 播放启动诊断日志：stderr + `/tmp/yinhe-play.log`（GUI 双击启动时 stderr
/// 不可见）。诊断用，定位后删除。
/// 记录当前播放的 MIDI 文件名（诊断日志；UI 在发送 Play 前调用）。
pub fn log_playing_midi(name: &str) {
    play_log(&format!("[play] 播放 MIDI：{name}"));
}

pub(crate) fn play_log(msg: &str) {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let line = format!("[{ts:.3}] {msg}");
    // iOS 沙箱里 `/tmp` 不可写；用 temp_dir()（沙箱 tmp，可被 devicectl 读取）。
    let path = std::env::temp_dir().join("yinhe-play.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        use std::io::Write;
        let _ = writeln!(f, "{line}");
    }
    eprintln!("{line}");
}

pub(crate) struct RendererSharedState {
    pub(crate) playback: PlaybackShared,
    pub(crate) sf: SoundfontShared,
    /// 输出回调发布的实时输出时钟（渲染线程据此给每块分配输出帧区间）。
    pub(crate) live_clock: Arc<LiveOutputClockShared>,
    /// 欠载累计样本数（立体声交错）：播放中 cpal 回调从 ring 取不到足够样本
    /// 而补零的总量。非零增长 = 渲染跟不上（音频断续/咔哒的客观指标）。
    pub(crate) underrun_samples: Arc<AtomicU64>,
    /// 模型/音色库/音频就绪后的 UI 唤醒（跨线程调用，不在实时回调里使用）。
    pub(crate) wake: yinhe_core::WakeNotifier,
}

/// 播放位置与 ring 重置相关的共享状态。
pub(crate) struct PlaybackShared {
    pub(crate) producer_sample_position: Arc<AtomicU64>,
    /// 循环回绕累计绝对偏移（`绝对 = 逻辑 + offset`）。cpal 回调用它把
    /// 已消费绝对样本换算成逻辑播放位置。
    pub(crate) loop_wrap_offset: Arc<AtomicU64>,
    pub(crate) playing: Arc<AtomicBool>,
    /// 渲染器是否正在主动产出音频（播放/试听/空闲乐器/尾音）。
    /// cpal 回调据此把 ring 补零计为欠载，覆盖未播放的纯试听场景。
    pub(crate) render_active: Arc<AtomicBool>,
    pub(crate) duration_samples: Arc<AtomicU64>,
    pub(crate) initialized: Arc<AtomicBool>,
    /// 每次 seek/reload 等需要让 cpal 回调清 ring 的操作都会 `fetch_add(1)`。
    /// cpal 回调入口对比自己记录的 acknowledged_generation，不一致就丢弃
    /// `clear_ring_write` 之前的旧音频并重定位消费位置。
    /// 生产者**不再等 ack** —— cpal 回调停了的话，等 ack 会永久卡死 renderer（P0-3）。
    pub(crate) reset_generation: Arc<AtomicU64>,
    /// 清空瞬间的"新音频起点"采样位置：ring 中 `clear_ring_write` 之后推入的
    /// 音频从该位置开始。cpal 回调 ack 时把消费位置对准这里。
    pub(crate) clear_base_sample: Arc<AtomicU64>,
    /// 清空瞬间 ring 的写入计数。cpal 回调 ack 时丢弃该值之前的全部内容
    /// （旧音频），保留之后推入的新音频 —— 比整体 clear 更竞态安全。
    pub(crate) clear_ring_write: Arc<AtomicUsize>,
    /// 复音诊断快照（渲染线程每块更新，UI 无锁读取）。
    pub(crate) diagnostics: Arc<VoiceDiagnosticsShared>,
    /// 最终输出安全诊断（渲染线程发布引擎累计；设备回调累加 device_*）。
    pub(crate) output_safety: Arc<crate::output_guard::OutputSafetyShared>,
}

impl PlaybackShared {
    /// 把引擎块末统计与实时预算一次性发布给 UI 线程。
    fn publish_diagnostics(&self, engine: &AudioEngine) {
        self.diagnostics.store(
            engine.voice_stats(),
            engine.configured_max_voices(),
            engine.effective_voice_budget(),
        );
        self.output_safety.store_render(engine.output_safety());
    }
}

/// 音色库加载与就绪相关的共享状态。
pub(crate) struct SoundfontShared {
    /// 已加载完成的通道音色库数（每通道一条 `LoadedSoundFont` 结果 +1）。
    /// UI 据此驱动"加载音色库"stage 的真实进度（完成计数，不预填）。
    pub(crate) loaded: Arc<AtomicUsize>,
    /// 音频完全就绪：LoadModel 相关的全部初始化完成
    /// （初始化 + 采样上传 + 管线预热）。UI 用它 gate"加载完成"提示，
    /// 保证用户看到加载完成时点播放能立即响应。
    pub(crate) audio_ready: Arc<AtomicBool>,
    /// 音色库切换代次：每次 `SetSoundFonts` +1。worker 只处理最新代次，
    /// 旧代次的加载结果直接丢弃（频繁切换时 latest-wins，不被旧库阻塞）。
    pub(crate) generation: Arc<AtomicU64>,
    /// 当前代次是否仍在加载音色库（UI 小进度条用）。
    pub(crate) loading: Arc<AtomicBool>,
    /// 当前代次需要加载的组数（按相同 paths 分组的组数）。
    pub(crate) total: Arc<AtomicUsize>,
    /// 当前代次已完成（或已丢弃）的组数。
    pub(crate) done: Arc<AtomicUsize>,
    /// 音色库加载的细粒度进度（0..1000）：解析/加载/上传各阶段由 worker 与
    /// 结果应用处更新，UI 不再只有 0 和 100%。
    pub(crate) progress: Arc<AtomicU32>,
}

impl SoundfontShared {
    pub(crate) fn new() -> Self {
        Self {
            loaded: Arc::new(AtomicUsize::new(0)),
            audio_ready: Arc::new(AtomicBool::new(false)),
            generation: Arc::new(AtomicU64::new(0)),
            loading: Arc::new(AtomicBool::new(false)),
            total: Arc::new(AtomicUsize::new(0)),
            done: Arc::new(AtomicUsize::new(0)),
            progress: Arc::new(AtomicU32::new(0)),
        }
    }

    /// 尝试把音频标记为就绪；仍在加载音色库时返回 `false`。
    ///
    /// 返回值是「本次是否首次置位」，仅用于日志去重。
    ///
    /// 注意：**不能**用 `total > 0` 判断还在加载。`total` 是「本轮需要加载
    /// 几组」的数量统计，加载完成后它仍然是正数（下一轮进度还要用）。
    /// 曾经的 `yinhe_cpu_engine() && total > 0` 条件会让配了音色库的工程永远
    /// 不置位 `audio_ready`：音色库已加载完，加载卡却一直停在完成前，
    /// 播放键也被 `audio_ready` gate 拦住。加载状态只看 `loading`。
    fn try_mark_audio_ready(&self) -> bool {
        if self.loading.load(Ordering::Acquire) {
            return false;
        }
        !self.audio_ready.swap(true, Ordering::AcqRel)
    }
}

impl RendererSharedState {
    pub(crate) fn new(sample_rate: u32) -> Self {
        Self {
            playback: PlaybackShared {
                producer_sample_position: Arc::new(AtomicU64::new(0)),
                loop_wrap_offset: Arc::new(AtomicU64::new(0)),
                playing: Arc::new(AtomicBool::new(false)),
                render_active: Arc::new(AtomicBool::new(false)),
                duration_samples: Arc::new(AtomicU64::new(0)),
                initialized: Arc::new(AtomicBool::new(false)),
                reset_generation: Arc::new(AtomicU64::new(0)),
                clear_base_sample: Arc::new(AtomicU64::new(0)),
                clear_ring_write: Arc::new(AtomicUsize::new(0)),
                diagnostics: Arc::new(VoiceDiagnosticsShared::default()),
                output_safety: Arc::new(crate::output_guard::OutputSafetyShared::default()),
            },
            sf: SoundfontShared::new(),
            underrun_samples: Arc::new(AtomicU64::new(0)),
            live_clock: LiveOutputClockShared::new(sample_rate),
            wake: yinhe_core::WakeNotifier::new(),
        }
    }
}

struct AudioRenderer {
    engine: AudioEngine,
    ring: AudioRingProducer,
    state: RendererSharedState,
    limiter: VolumeLimiter,
    cmd_rx: Receiver<AudioCommand>,
    /// 传输命令通道（无界）：Play/Resume/Pause/Stop/Seek 优先、保序处理。
    transport_rx: Receiver<AudioCommand>,
    worker_tx: Sender<WorkerCmd>,
    prepared_rx: Receiver<WorkerResult>,
    shutdown: Arc<AtomicBool>,
    scratch: Vec<f32>,
    /// 恢复/seek 后剩余淡入帧数（见 `pause_fade_frames`）。
    fade_in_frames: usize,
    /// 暂停/停止后是否继续渲染 insert 尾音。
    tailing: bool,
    /// 连续静音块计数（尾音结束时停渲染）。
    tail_silent_blocks: u32,
    /// cpal 回调已消费的采样位置（听音位置，由回调线程更新）。
    /// 非显式 reload / 掩码切换 / 音色加载完成时，seek 与 ring 清空都锚定它，
    /// 保证播放中的编辑/切换**不移动**听音位置（只有 Play/Seek/Stop 才动）。
    consumer_position: Arc<AtomicU64>,
    /// latest-wins 槽：轨道 mute/solo 掩码（UI 写，每轮消费最新值——
    /// 命令通道满合并时 `SkipTracks` 命令可能被丢，本槽保证必达）。
    pending_skip: Arc<Mutex<Option<TrackMasks>>>,
    /// latest-wins 槽：AM lane M/S 试听旁通集（见 `pending_skip`）。
    pending_am_ms: Arc<Mutex<Option<Arc<AmMuteMap>>>>,
    /// 预览激活时的 ring 目标（帧数）：≥ cpal 回调帧数，避免回调欠载静音卡顿。
    preview_target_frames: usize,
    /// cpal 回调每次请求的帧数（用于固定输入延迟补偿下限）。
    callback_frames: usize,
    /// 当前已设置到实时 MIDI 调度器的固定输入→输出延迟（帧）。
    applied_live_input_latency: u32,
    /// 被替换/移除的 insert 处理器退回 UI 线程（渲染线程不做 deactivate）。
    insert_return_tx: Sender<Vec<Box<dyn yinhe_mixer::InsertProcessor>>>,
    /// 被替换/移除的乐器处理器退回 UI 线程（渲染线程不做 deactivate）。
    instrument_return_tx: Sender<(u64, Box<dyn yinhe_mixer::InstrumentProcessor>)>,
    /// 采样插值方式（初始化 CpuSynth 时写入）。
    interpolation: Interpolation,
    /// 播放启动诊断：Play 时刻与目标位置（首块渲染完成后打印一次耗时）。
    play_timing: Option<(Instant, u64)>,
    /// 播放启动诊断：还要统计多少个输出块（Play 后 200 块 ≈ 2s）。
    play_probe: u32,
    /// 播放启动诊断：Play 的起点采样 + 2s 窗口内的输出统计。
    play_from_sample: u64,
    play_peak_max: f32,
    play_zero_chunks: u32,
    play_nonzero_chunks: u32,
    play_voices_max: u64,
    /// 实时输出时钟推进器：每块进入 ring 前分配输出时间轴帧区间。
    live_clock: LiveClockProducer,
    /// 导出任务（Some = 导出模式：不推 ring、不发布播放状态，连续离线渲染写 WAV）。
    export: Option<ExportJob>,
    /// 冻结任务（Some = 冻结离线渲染模式）。
    freeze: Option<FreezeJob>,
}

impl AudioRenderer {
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    fn new(
        engine: AudioEngine,
        ring: AudioRingProducer,
        state: RendererSharedState,
        cmd_rx: Receiver<AudioCommand>,
        transport_rx: Receiver<AudioCommand>,
        worker_tx: Sender<WorkerCmd>,
        prepared_rx: Receiver<WorkerResult>,
        shutdown: Arc<AtomicBool>,
        consumer_position: Arc<AtomicU64>,
        pending_skip: Arc<Mutex<Option<TrackMasks>>>,
        pending_am_ms: Arc<Mutex<Option<Arc<AmMuteMap>>>>,
        // cpal 回调每次请求的帧数（预览时 ring 目标下限，避免回调欠载静音）。
        callback_frames: usize,
        insert_return_tx: Sender<Vec<Box<dyn yinhe_mixer::InsertProcessor>>>,
        instrument_return_tx: Sender<(u64, Box<dyn yinhe_mixer::InstrumentProcessor>)>,
        interpolation: Interpolation,
    ) -> Self {
        let render_chunk_frames = RENDER_CHUNK_FRAMES;
        let sample_rate = engine.sample_rate;
        let live_clock = LiveClockProducer::new(Arc::clone(&state.live_clock));
        Self {
            engine,
            ring,
            state,
            live_clock,
            limiter: VolumeLimiter::new(sample_rate),
            transport_rx,
            export: None,
            freeze: None,
            cmd_rx,
            worker_tx,
            prepared_rx,
            shutdown,
            scratch: vec![0.0; render_chunk_frames * STEREO_CHANNELS],
            fade_in_frames: 0,
            tailing: false,
            tail_silent_blocks: 0,
            consumer_position,
            pending_skip,
            pending_am_ms,
            preview_target_frames: PREVIEW_TARGET_FRAMES.max(callback_frames),
            callback_frames,
            applied_live_input_latency: 0,
            insert_return_tx,
            instrument_return_tx,
            interpolation,
            play_timing: None,
            play_probe: 0,
            play_from_sample: 0,
            play_peak_max: 0.0,
            play_zero_chunks: 0,
            play_nonzero_chunks: 0,
            play_voices_max: 0,
        }
    }

    /// 标记音频就绪（幂等）：UI 的"加载完成"提示以此为准。
    fn mark_audio_ready(&self) {
        #[cfg(feature = "tracy")]
        let _ready_span = tracy_client::span!("Audio::Ready");
        // 音色库仍在加载（worker 解析 key map / 注册 CpuSynth）时不能提前
        // 放行：此时按 Play 会渲染成静音，用户听到的是"加载完成后还要再等
        // 几秒"。就绪条件只看 `loading`，见 `SoundfontShared::try_mark_audio_ready`。
        if self.state.sf.try_mark_audio_ready() {
            play_log("[play] 音频就绪（模型+音色库+采样上传+管线预热完成）");
            self.state.wake.notify();
        }
    }

    /// 把引擎攒下的退回 insert 处理器送回 UI 线程。
    fn flush_insert_returns(&mut self) {
        let returns = self.engine.drain_insert_returns();
        if !returns.is_empty() {
            let _ = self.insert_return_tx.send(returns);
        }
    }

    /// 把引擎攒下的退回乐器处理器送回 UI 线程。
    fn flush_instrument_returns(&mut self) {
        let returns = self.engine.drain_instrument_returns();
        for p in returns {
            let _ = self.instrument_return_tx.send(p);
        }
    }

    fn run(&mut self) {
        let mut last_underrun_report = std::time::Instant::now();
        let mut last_underrun_total = 0u64;
        while !self.shutdown.load(Ordering::Relaxed) {
            let mut did_work = self.process_commands() | self.process_worker_results();
            self.flush_insert_returns();
            self.flush_instrument_returns();
            if self.export.is_some() {
                // 导出模式：不推 ring、不发布播放状态（UI 保持停止外观），
                // 连续离线渲染；每轮仍处理命令（取消/参数/编辑）。
                // 不与实时线程争节奏：这里不 sleep，否则 512 帧/1ms 会把
                // 导出速度硬顶在约 10.7x 实时（48k）。
                self.step_export();
                continue;
            }
            if self.freeze.is_some() {
                // 冻结离线渲染：与导出相同，不推 ring、不按实时节奏让出 CPU。
                self.step_freeze();
                continue;
            }

            did_work |= self.render_if_needed();

            // 欠载诊断：每秒报告 ring 补零增量（>0 = 渲染跟不上实时）。
            if last_underrun_report.elapsed() >= Duration::from_secs(1) {
                let total = self.state.underrun_samples.load(Ordering::Relaxed);
                if total > last_underrun_total {
                    let delta = total - last_underrun_total;
                    let ms = delta as f64 / 2.0 / self.engine.sample_rate as f64 * 1000.0;
                    eprintln!(
                        "[audio] 欠载：+{delta} 样本（≈{ms:.1}ms，累计 {}）——渲染跟不上实时",
                        total
                    );
                    last_underrun_total = total;
                }
                last_underrun_report = std::time::Instant::now();
            }
            if let Some((t, from)) = self.play_timing
                && self.engine.sample_position() != from
            {
                play_log(&format!(
                    "[play] 首块就绪（指示线可推进）={:?}",
                    t.elapsed()
                ));
                self.play_timing = None;
            }

            self.publish_state();

            if !did_work {
                thread::sleep(WAKE_SLEEP);
            }
        }
    }

    /// 暂停/停止前渲染一段 10ms **输入侧**淡出推入 ring：干声平滑收掉，
    /// insert 链里已经积累的 delay/reverb 尾音保留下来继续衰减。
    ///
    /// 淡出块必须完整排进 ring（排在已预渲染的音频之后），否则暂停仍会
    /// 在某个点硬切；音频线程会持续消费 ring，这里小睡等待空位（有上限）。
    fn render_pause_fade_out(&mut self) {
        if !self.engine.playing() || !self.state.playback.initialized.load(Ordering::Acquire) {
            return;
        }
        let frames = pause_fade_frames(self.engine.sample_rate);
        let mut buf = vec![0.0f32; frames * STEREO_CHANNELS];
        self.engine.set_pause_fade_out(frames);
        self.engine.render(&mut buf);
        self.limiter.limit(&mut buf);
        let fault = crate::output_guard::guard_output_block(&mut buf);
        if !fault.is_clean() {
            self.limiter.reset();
            self.engine.record_output_fault(fault);
        }
        let deadline = Instant::now() + Duration::from_millis(250);
        let mut offset = 0;
        while offset < buf.len() && Instant::now() < deadline {
            let n = self.ring.push_slice(&buf[offset..]);
            if n == 0 {
                thread::sleep(Duration::from_millis(1));
            } else {
                offset += n;
            }
        }
    }

    fn render_if_needed(&mut self) -> bool {
        // 预览组非空或有余音时强制渲染：未播放时也要输出。
        // 预览引擎是独立合成器（不依赖模型），所以预览时不需要 initialized。
        let previewing = self.engine.previewing();
        // 乐器插件空闲渲染：存在已安装乐器时停止状态也持续 process
        //（GUI 键盘、插件预览、插件尾音 —— 成熟 DAW 语义：乐器始终在跑）。
        let idle_instruments = !self.engine.playing() && self.engine.has_instruments();
        // 暂停/停止后的尾音渲染：继续跑混音链，直到 delay/reverb 自然消失。
        let tailing = self.tailing
            && !self.engine.playing()
            && self.state.playback.initialized.load(Ordering::Acquire);
        if !self.engine.playing() && !previewing && !idle_instruments && !tailing {
            // 暂停时把待发的插件参数送达（否则调参数要等播放才生效）。
            // 不依赖 initialized：空工程挂乐器插件也要能立即调参数。
            self.engine.flush_pending_plugin_params();
            return false;
        }
        if !self.state.playback.initialized.load(Ordering::Acquire)
            && !previewing
            && !idle_instruments
        {
            return false;
        }

        // 预览/空闲乐器监听用更小的 ring 目标（512 帧 ≈ 10ms）：都是交互操作，
        // NoteOn 后要等 ring 里已有音频播完才出声，目标 4096 帧会带来约 85ms
        // 延迟，快速拖动/弹键盘时每个音都滞后、听感响应很慢。
        let target_samples = if previewing || idle_instruments || tailing {
            self.preview_target_frames * STEREO_CHANNELS
        } else {
            TARGET_BUFFER_FRAMES * STEREO_CHANNELS
        };
        // 只统计清空边界之后尚未消费的音频：seek 后旧音频仍物理占着 ring，
        // 但它会在 cpal 回调 ack 时被 `discard_before` 丢弃，不能当作预缓冲。
        // 若按物理 len 判断，旧音频会占满目标让渲染器停产，ack 清掉后正好
        // 缺一块（每次跳转开头缺音频）。free_space 仍按物理占用判断。
        let clear_marker = self.state.playback.clear_ring_write.load(Ordering::Acquire);
        let buffered = self.ring.unconsumed_after(clear_marker);
        if buffered >= target_samples {
            return false;
        }

        let free = self.ring.free_space();
        if free < self.scratch.len() {
            return false;
        }

        // 实时播放块的整体耗时（含混音/限幅）用于复音预算反馈。预览/尾音
        // 不参与，导出/冻结走独立离线路径。
        let adapting = self.engine.playing() && !previewing;
        let block_frames = self.scratch.len() / STEREO_CHANNELS;
        let target_frames = if previewing || idle_instruments || tailing {
            self.preview_target_frames
        } else {
            TARGET_BUFFER_FRAMES
        };
        // 固定延迟补偿：实时 MIDI 事件映射到尚未渲染的帧，覆盖 ring 预渲染目标 +
        // 渲染块长 + 设备回调延迟（至少一个回调块），跨批次保持稳定时间轴。
        let playback_delay_frames = self
            .state
            .live_clock
            .max_playback_delay_frames(self.engine.sample_rate)
            .max(self.callback_frames as u32);
        let render_step = self
            .state
            .live_clock
            .max_callback_frames()
            .max(block_frames as u32)
            .max(self.callback_frames as u32);
        let input_latency = (target_frames as u32)
            .saturating_add(render_step)
            .saturating_add(playback_delay_frames);
        if input_latency != self.applied_live_input_latency {
            self.engine.set_live_input_latency_frames(input_latency);
            self.applied_live_input_latency = input_latency;
        }
        // 本块将被推入 ring：按输出回调锚点 + 预渲染余量分配它在输出时间轴上的帧区间。
        let block_clock = self.live_clock.begin_block(block_frames);
        let t_block = Instant::now();
        if self.engine.playing() {
            let t_render = Instant::now();
            self.engine.set_live_block_clock(block_clock);
            self.engine.render(&mut self.scratch);
            if self.play_timing.is_some() {
                play_log(&format!(
                    "[play] engine.render 块耗时={:?}",
                    t_render.elapsed()
                ));
            }
        } else if idle_instruments {
            // 未播放但有乐器：只驱动乐器插件与混音输出（不推进走带）。
            self.engine.set_live_block_clock(block_clock);
            self.engine.render_idle(&mut self.scratch);
        } else if previewing {
            // 未播放的纯试听：预览音频走 engine 的同一 mixer + 通道 DSP。
            self.engine.set_live_block_clock(block_clock);
            self.engine.render(&mut self.scratch);
        } else if tailing {
            // 暂停/停止尾音：不推进走带、不派发音符，只让 insert/bus/master 衰减。
            self.engine.render_tail(&mut self.scratch);
        } else {
            // 未播放：主引擎不渲染，输出静音。
            self.scratch.fill(0.0);
        }

        // 每轨电平读数发布（所有分支统一；未播放 → 0）。
        self.engine.publish_track_levels();

        // 输出限幅（GPU/CPU 路径统一在此处理；合成器内部不做 DSP）。
        self.limiter.limit(&mut self.scratch);

        // 恢复/seek 后的淡入（10ms）：从静音或新相位直接开始有阶跃（"滋"）。
        if self.fade_in_frames > 0 {
            let frames = self.scratch.len() / STEREO_CHANNELS;
            let n = self.fade_in_frames.min(frames);
            let total = pause_fade_frames(self.engine.sample_rate) as f32;
            for f in 0..n {
                let g = 1.0 - (self.fade_in_frames - f) as f32 / total;
                let o = f * STEREO_CHANNELS;
                self.scratch[o] *= g;
                self.scratch[o + 1] *= g;
            }
            self.fade_in_frames -= n;
        }

        // 最终输出防线（限幅/淡入之后、入 ring 之前）：异常块整块静音并重置
        // 限幅器，避免坏样本进入 ring 或污染后续块。
        let fault = crate::output_guard::guard_output_block(&mut self.scratch);
        if !fault.is_clean() {
            self.limiter.reset();
            self.engine.record_output_fault(fault);
        }

        // 实时负载反馈：块耗时相对块时长 + ring 预缓冲余量 → 复音预算。
        // 快速收缩、持续低负载后平滑恢复；输入使用块末统计中的活跃声部
        // （排除已淘汰仍在淡出的声部），复用同一次渲染扫描，不再遍历 voices。
        let voice_stats = self.engine.voice_stats();
        if adapting {
            let frames = self.scratch.len() / STEREO_CHANNELS;
            let block_duration =
                Duration::from_secs_f64(frames as f64 / self.engine.sample_rate as f64);
            let headroom = buffered as f32 / (TARGET_BUFFER_FRAMES * STEREO_CHANNELS) as f32;
            self.engine.adapt_voice_budget(
                t_block.elapsed(),
                block_duration,
                headroom,
                voice_stats.active,
            );
        }

        if self.play_probe > 0 {
            self.play_probe -= 1;
            let peak = self.scratch.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
            self.play_peak_max = self.play_peak_max.max(peak);
            self.play_voices_max = self.play_voices_max.max(voice_stats.alive() as u64);
            if peak == 0.0 {
                self.play_zero_chunks += 1;
            } else {
                self.play_nonzero_chunks += 1;
            }
            if self.play_probe == 199 {
                // 首块单独打一行：确认 Play 是否立刻有输出。
                play_log(&format!(
                    "[play] 首块 peak={peak:.4} pos={:.3}s tick={} voices={}",
                    self.engine.sample_position() as f64 / self.engine.sample_rate as f64,
                    self.engine.current_tick(),
                    voice_stats.alive()
                ));
            }
            if self.play_probe == 0 {
                play_log(&format!(
                    "[play] 2s 总结 from={:.3}s peak_max={:.4} 非静音块={}/{} voices_max={}",
                    self.play_from_sample as f64 / self.engine.sample_rate as f64,
                    self.play_peak_max,
                    self.play_nonzero_chunks,
                    self.play_nonzero_chunks + self.play_zero_chunks,
                    self.play_voices_max,
                ));
            }
        }

        // 尾音结束判定：连续若干块低于静音阈值后停止渲染。
        if self.tailing {
            let peak = self.scratch.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
            if peak < TAIL_SILENCE_PEAK {
                self.tail_silent_blocks += 1;
                if self.tail_silent_blocks >= TAIL_SILENCE_BLOCKS {
                    self.tailing = false;
                }
            } else {
                self.tail_silent_blocks = 0;
            }
        }

        let pushed = self.ring.push_slice(&self.scratch);
        debug_assert_eq!(pushed, self.scratch.len());
        true
    }

    /// 清空 ring 缓冲并记录清空边界。
    ///
    /// `base` = 清空后听音位置应锚定的采样位置：
    /// - 显式 seek（Play/Seek/Stop）：引擎刚 seek 过，用 `engine.sample_position()`；
    /// - 非显式操作（reload / 掩码切换 / 音色加载）：用 `consumer_position`（听音位置），
    ///   保证播放中的编辑/切换**不移动**听音位置。
    fn clear_buffered_audio(&mut self, base: u64) {
        // 不直接调 `self.ring.clear()`：它和 cpal 回调的 `pop_into` 并发时会
        // 把 cpal 刚推进的 read 指针覆盖回 write，下次回调会把旧数据当新数据读出 → 杂音。
        // 改为记录"清空边界"并 bump `reset_generation`，由 cpal 回调入口（单线程，
        // 与 pop_into 天然串行）用 `discard_before` 只丢弃边界前的旧音频。
        // 边界之后可能已推入新音频（模型已加载时渲染很快，ack 常晚于新音频入队），
        // 整体 clear 会把新播放位置的开头一起丢掉 —— 第二次播放开头缺失的根因。
        self.state
            .playback
            .producer_sample_position
            .store(base, Ordering::Release);
        self.state
            .playback
            .clear_base_sample
            .store(base, Ordering::Release);
        self.state
            .playback
            .clear_ring_write
            .store(self.ring.write_position(), Ordering::Release);
        // 消费位置被重定位到逻辑位置 base：回绕偏移必须归零，否则 cpal 回调
        // 上报的逻辑位置会整体偏移一个循环长度。
        self.engine.playback.loop_wrap_offset = 0;
        self.state
            .playback
            .loop_wrap_offset
            .store(0, Ordering::Release);
        self.state
            .playback
            .reset_generation
            .fetch_add(1, Ordering::AcqRel);
    }

    // ── 导出模式（渲染线程内，复用实时引擎与插件实例） ──

    fn publish_state(&self) {
        self.state
            .playback
            .producer_sample_position
            .store(self.engine.sample_position(), Ordering::Release);
        self.state
            .playback
            .loop_wrap_offset
            .store(self.engine.playback.loop_wrap_offset, Ordering::Release);
        self.state.playback.publish_diagnostics(&self.engine);
        // 导出/冻结离线模式不推 ring，也不发布播放状态（UI 保持停止外观），
        // 否则 cpal 回调会把空 ring 误计为实时欠载。
        let offline = self.export.is_some() || self.freeze.is_some();
        self.state
            .playback
            .playing
            .store(!offline && self.engine.playing(), Ordering::Release);
        let render_active = !offline
            && (self.engine.playing()
                || self.engine.previewing()
                || self.engine.has_instruments()
                || self.tailing);
        self.state
            .playback
            .render_active
            .store(render_active, Ordering::Release);
    }
}

#[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
pub(crate) fn spawn_renderer(
    engine: AudioEngine,
    ring: AudioRingProducer,
    state: RendererSharedState,
    cmd_rx: Receiver<AudioCommand>,
    transport_rx: Receiver<AudioCommand>,
    worker_tx: Sender<WorkerCmd>,
    prepared_rx: Receiver<WorkerResult>,
    shutdown: Arc<AtomicBool>,
    consumer_position: Arc<AtomicU64>,
    pending_skip: Arc<Mutex<Option<TrackMasks>>>,
    pending_am_ms: Arc<Mutex<Option<Arc<AmMuteMap>>>>,
    // cpal 回调每次请求的帧数（预览时 ring 目标下限）。
    callback_frames: usize,
    insert_return_tx: Sender<Vec<Box<dyn yinhe_mixer::InsertProcessor>>>,
    instrument_return_tx: Sender<(u64, Box<dyn yinhe_mixer::InstrumentProcessor>)>,
    interpolation: Interpolation,
) -> Result<JoinHandle<()>, std::io::Error> {
    thread::Builder::new()
        .name("audio-renderer".into())
        .spawn(move || {
            // 长尾衰减防非规格化拖慢（x86；Arm no-op）。
            yinhe_synth::denormals::enable_flush_denormals();
            let mut renderer = AudioRenderer::new(
                engine,
                ring,
                state,
                cmd_rx,
                transport_rx,
                worker_tx,
                prepared_rx,
                shutdown,
                consumer_position,
                pending_skip,
                pending_am_ms,
                callback_frames,
                insert_return_tx.clone(),
                instrument_return_tx.clone(),
                interpolation,
            );
            renderer.run();
            // 导出中引擎被拆除（切文档/关工程）：把导出标记为中断，
            // 否则 UI 的进度卡永远停留在“导出中”。
            if let Some(job) = renderer.export.take()
                && let Ok(mut p) = job.progress_handle().lock()
            {
                p.finished = true;
                p.error = Some("导出被中断（音频引擎已重建）".into());
                p.status = "已中断".into();
            }
            // 引擎拆除：mixer 里的 insert 处理器全部退回 UI 线程回收
            //（CLAP deactivate 必须在管理线程做，不能在渲染线程 drop）。
            let leftovers = renderer.engine.mix.mixer.take_all_inserts();
            if !leftovers.is_empty() {
                let _ = insert_return_tx.send(leftovers);
            }
            // 引擎里仍在位的乐器处理器也退回 UI 线程回收。
            let inst_leftovers: Vec<(u64, Box<dyn yinhe_mixer::InstrumentProcessor>)> = renderer
                .engine
                .plugins
                .instruments
                .iter_mut()
                .filter_map(|slot| slot.take())
                .flat_map(|s| s.chain.into_iter().map(|p| (p.slot_id, p.processor)))
                .collect();
            for p in inst_leftovers {
                let _ = instrument_return_tx.send(p);
            }
            // 显式 drop AudioRenderer，释放 AudioEngine（含 Arc<YinModel> 和 SoundFont），
            // 然后 purge jemalloc arena 归还内存给 OS。
            drop(renderer);
            yinhe_memtrace::purge_free_pages();
        })
        .map_err(|e| {
            tracing::error!("Failed to spawn audio renderer thread: {e}");
            e
        })
}

/// 把 `(channel, paths)` 配置按 paths 分组：相同音色库集合的通道合并为一条
/// `LoadSoundFont`（worker 只加载一次，key map Arc 跨通道共享）。
pub(crate) fn group_sf_configs(configs: &[(u8, Vec<String>)]) -> Vec<(Vec<u8>, Vec<String>)> {
    let mut groups: Vec<(Vec<u8>, Vec<String>)> = Vec::new();
    for (channel, paths) in configs {
        // 空路径也要下发：引擎据此清空该通道槽位（移除音色库/静音 + 释放旧库），
        // 否则旧库残留（旧声音 + 旧内存）。
        match groups.iter_mut().find(|(_, p)| p == paths) {
            Some((channels, _)) => channels.push(*channel),
            None => groups.push((vec![*channel], paths.clone())),
        }
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seek(sample: u64) -> AudioCommand {
        AudioCommand::Seek { sample }
    }

    #[test]
    fn merge_transport_folds_consecutive_seeks() {
        let out = merge_transport_batch(vec![seek(10), seek(20), seek(30)]);
        assert_eq!(out.len(), 1);
        assert!(matches!(out[0], AudioCommand::Seek { sample: 30 }));
    }

    #[test]
    fn merge_transport_keeps_order_around_non_seek() {
        let out = merge_transport_batch(vec![
            AudioCommand::Play { from_sample: 0 },
            seek(10),
            seek(20),
            AudioCommand::Pause,
            seek(30),
            seek(40),
        ]);
        assert_eq!(out.len(), 4);
        assert!(matches!(out[0], AudioCommand::Play { from_sample: 0 }));
        assert!(matches!(out[1], AudioCommand::Seek { sample: 20 }));
        assert!(matches!(out[2], AudioCommand::Pause));
        assert!(matches!(out[3], AudioCommand::Seek { sample: 40 }));
    }

    #[test]
    fn merge_transport_empty() {
        assert!(merge_transport_batch(Vec::new()).is_empty());
    }

    /// 回归：配了音色库（`total > 0`）且加载完成（`loading = false`）时，
    /// 必须允许置位 `audio_ready`。曾用 `total > 0` 当作"仍在加载"，导致
    /// 音色库加载完后音频永不就绪、加载卡卡死、播放键提示"还在准备"。
    #[test]
    fn audio_ready_waits_for_loading_not_soundfont_count() {
        let sf = SoundfontShared::new();
        sf.total.store(1, Ordering::Relaxed);
        sf.loading.store(true, Ordering::Release);
        assert!(!sf.try_mark_audio_ready(), "加载中不能就绪");
        assert!(!sf.audio_ready.load(Ordering::Acquire));

        sf.loading.store(false, Ordering::Release);
        assert!(sf.try_mark_audio_ready(), "加载完成后必须能就绪");
        assert!(sf.audio_ready.load(Ordering::Acquire));
        assert!(!sf.try_mark_audio_ready(), "幂等：重复调用不再上报");
    }

    /// 诊断发布必须同时带上配置上限与自适应后的有效预算，且设置变更会重置预算。
    #[test]
    fn publish_diagnostics_exposes_configured_and_effective_budget() {
        let state = RendererSharedState::new(48_000);
        let mut engine = AudioEngine::new(
            48_000,
            crate::channel_layout::ChannelLayout::from_mask(vec![true; 1]),
        );
        engine.set_polyphony(yinhe_types::PolyphonyLimits::new(Some(2), 1024));
        state.playback.publish_diagnostics(&engine);
        let d = state.playback.diagnostics.load();
        assert_eq!(d.configured_max_voices, 1024);
        assert_eq!(d.effective_voice_budget, 1024);
        assert_eq!(d.alive(), 0);

        // 实时过载：有效预算低于用户配置上限，配置值保持不变。
        engine.adapt_voice_budget(
            Duration::from_millis(80),
            Duration::from_millis(10),
            0.0,
            1000,
        );
        state.playback.publish_diagnostics(&engine);
        let d = state.playback.diagnostics.load();
        assert_eq!(d.configured_max_voices, 1024);
        assert!(d.effective_voice_budget < 1024);
        assert!(d.effective_voice_budget >= 64);

        // 用户重新设置复音上限：预算恢复到新上限。
        engine.set_polyphony(yinhe_types::PolyphonyLimits::new(Some(2), 512));
        state.playback.publish_diagnostics(&engine);
        let d = state.playback.diagnostics.load();
        assert_eq!(d.configured_max_voices, 512);
        assert_eq!(d.effective_voice_budget, 512);
    }
}
