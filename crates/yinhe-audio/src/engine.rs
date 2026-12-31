use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::Arc;
use std::sync::Mutex;

use yinhe_core::YinModel;
use yinhe_mixer::{InsertProcessor, InstrumentProcessor, MixerGraph, MixerParams};
use yinhe_types::{Interpolation, KEY_COUNT};

use crate::audio_model::{ActiveNote, AudioModel, SortedCC};
use crate::channel::ChaseSkip;
use crate::channel_layout::ChannelLayout;
use crate::spawn::AudioCommand;

/// 引擎渲染块长（帧）。实时渲染块（audio_renderer 的 scratch）与之对齐；
/// 导出用更大的块，首次 render 时 mixer/暂存按实际块长 resize（每引擎至多一次）。
pub(crate) const ENGINE_BLOCK_FRAMES: usize = 512;

/// 引擎可能请求的最大渲染块长（帧）。
///
/// **插件激活契约**：所有 insert/乐器插件必须按此能力激活（`yinhe-egui` 的
/// `activate` 调用），否则插件内部按小块分配的缓冲会被更大的块越界
/// （此前的 4096 大块曾让 512 激活的插件每块只处理前 512 帧）。
/// 引擎任何路径（实时/导出）的块长都不得超过该值。
pub const MAX_ENGINE_BLOCK_FRAMES: usize = 4096;

/// 合成后端与音源参数（唯一后端 YinheCpu）。
pub(crate) struct SynthState {
    /// yinhe-synth CPU 合成器（引擎构造时即创建）。
    pub(crate) cpu_synth: yinhe_synth::CpuSynth,
    /// 本引擎内各合成器实例（主/预览/实时直通）共享的 rayon 渲染池。
    /// 后台离线导出等独立生命周期实例可注入自己的池，避免互相抢核。
    pub(crate) render_pool: Option<Arc<rayon::ThreadPool>>,
    /// 采样插值方式（CpuSynth 创建/更新时应用）。
    pub(crate) interpolation: Interpolation,
    /// 忽略力度 ≤ 该值的音符（0 = 不忽略）。
    pub(crate) ignore_velocity: u8,
    /// 最大复音数（用户设置的上限）。
    pub(crate) max_voices: usize,
    /// 实时过载时复用的同批起音工作区。
    pub(crate) onsets: crate::onsets::Onsets,
    /// 实时负载反馈控制的复音预算（只在用户上限以下收缩）。
    pub(crate) voice_budget: crate::voice_budget::AdaptiveVoiceBudget,
    /// 音符试听预览合成器（独立实例，不经主引擎 voice）。
    pub(crate) preview: Option<crate::preview_engine::PreviewEngine>,
}

/// 导出/冻结运行态。
pub(crate) struct ExportState {
    /// 导出模式：忽略走带循环（导出必须线性跑完整时间轴）。
    pub(crate) export_mode: bool,
    /// 冻结捕获中的目标缓冲。
    pub(crate) freeze_capture: Option<FreezeCapture>,
}

/// 混音台运行态：处理图、持久化参数副本、乐器求和暂存与内置 DSP。
pub(crate) struct MixerState {
    /// 混音处理图：通道数 = compacted 通道数，dense 索引与通道布局对齐。
    pub(crate) mixer: MixerGraph,
    /// 混音台持久化参数的引擎侧副本（按源通道索引）。
    pub(crate) mixer_params: MixerParams,
    /// 乐器求和用的临时缓冲：链内第 2 个及以后的乐器输出先写这里再累加。
    pub(crate) scratch_l: Vec<f32>,
    pub(crate) scratch_r: Vec<f32>,
    /// 乐器事件合并用的临时缓冲（广播事件 + 定向参数事件）。
    pub(crate) event_scratch: Vec<yinhe_mixer::PluginEvent>,
    /// 内置音源通道处理段（CC7/10/11/71/74），索引 = dense 通道。
    pub(crate) channel_dsp: Vec<crate::channel_dsp::ChannelDspChain>,
}

/// 插件宿主状态：乐器链、回收队列、音频素材与乐器预览。
pub(crate) struct PluginHostState {
    /// 被替换/移除的 insert 处理器：渲染线程不能 deactivate 插件，
    /// 攒在这里由 renderer 送回 UI 线程回收。
    pub(crate) insert_returns: Vec<Box<dyn InsertProcessor>>,
    /// 被替换/移除的乐器处理器：同样不能在渲染线程 deactivate，攒在
    /// 这里由 renderer 送回 UI 线程回收（与 insert 同通道回流）。
    pub(crate) instrument_returns: Vec<(u64, Box<dyn InstrumentProcessor>)>,
    /// 乐器实例，长度 = `compacted_channels`，只有乐器 dense 槽位非空。
    pub(crate) instruments: Vec<Option<crate::instrument::InstrumentSource>>,
    /// 已解码音频素材（uuid → PCM + 峰值）。由 UI 后台解码后经
    /// `AudioCommand::SetAudioSource` 推入；素材池只增不减。
    pub(crate) audio_sources:
        std::collections::HashMap<String, Arc<crate::audio_source::DecodedAudio>>,
    /// 插件预览的活动音符：到期/停止时向对应乐器通道发 NoteOff。
    pub(crate) plugin_previews: Vec<PluginPreviewNote>,
}

/// 播放时间线与模型派发状态（tick/sample 双域、音符游标、循环）。
pub(crate) struct PlaybackState {
    pub(crate) sample_position: u64,
    /// 循环回绕累计的绝对位置偏移：`绝对 sample = 逻辑 sample + offset`。
    pub(crate) loop_wrap_offset: u64,
    /// dispatch 基准（tick 域）：与 sample_position 同步推进。
    pub(crate) current_tick: u32,
    pub(crate) playing: bool,
    /// 暂停/停止时的输入侧淡出剩余帧数（0 = 无）。
    pub(crate) pause_fade_remaining: usize,
    /// 本次淡出的总帧数。
    pub(crate) pause_fade_total: usize,
    pub(crate) duration_samples: u64,
    /// 每 key 桶的 dispatch 游标。
    pub(crate) note_cursor: [crate::playback_cursor::PlaybackNoteCursor; KEY_COUNT],
    /// 当前模型（dispatch/seek 直接从 `notes[key]` 顺序读）。
    pub(crate) yin_model: Option<Arc<YinModel>>,
    /// `Arc` 共享给 worker 线程做 chase 计算。
    pub(crate) cc_events: Arc<Vec<SortedCC>>,
    /// 按 `(tick, track)` 排序的原始 SysEx 时间线（稀疏；无 SysEx 工程为空 Vec）。
    pub(crate) sysex_events: Arc<Vec<crate::midi_device::PlaySysex>>,
    pub(crate) sysex_cursor: usize,
    /// 轨内 Bank/PC 鼓组声明时间线游标（按 tick 稀疏推进）。
    pub(crate) percussion_cursor: usize,
    /// 设备级模式状态（GM/GS/XG），随 SysEx 播放与 seek 重放同步更新。
    pub(crate) device_state: crate::midi_device::DeviceState,
    pub(crate) cc_cursor: usize,
    /// 自最近一次 `seek_to` 以来实际发送的控制器打点。
    pub(crate) dispatched_skip: ChaseSkip,
    /// min-heap by end_sample：堆顶是最早结束的音符。
    pub(crate) active_notes: BinaryHeap<Reverse<ActiveNote>>,
    pub(crate) ended_notes: Vec<ActiveNote>,
    /// 采样级聚合模型（音频轨、插件参数事件等）。
    pub(crate) model: Option<AudioModel>,
    /// 控制/SysEx 来源跳过掩码（用户手动静音；独奏不改动它）。
    pub(crate) skip_track: Vec<bool>,
    /// 音符/音频发声跳过掩码（手动静音 + 独奏隔离）；空 = 跟随 skip_track。
    pub(crate) skip_notes: Vec<bool>,
    /// span 派发用：每轨本次 span 的 dense 输出通道（u32::MAX = 跳过），
    /// 每次 `try_dispatch_cpu_span` 重算，避免逐 NoteOn 重复路由查询。
    pub(crate) dispatch_track_dense: Vec<u32>,
    /// AR 自动化 lane 的 M/S 试听旁通集。
    pub(crate) am_ms: Arc<crate::spawn::AmMuteMap>,
    /// 每条音轨的 lane 跳过掩码。
    pub(crate) am_lane_skip: Vec<Vec<bool>>,
    /// 模型异步加载期间收到 Play 时暂存的起点。
    pub(crate) pending_play_from_sample: Option<u64>,
    /// Linear/Curve 自动化段播放时的中间事件 tick 间隔。
    pub(crate) automation_density: u32,
    /// cc_events / 模型的代次（过期 chase 结果据此丢弃）。
    pub(crate) chase_generation: u64,
    /// 黑乐谱工作区：自动化只展平纯 MIDI target。
    pub(crate) midi_only_automation: bool,
    /// 当前 dispatch 段起点的绝对 sample。
    pub(crate) segment_start_sample: u64,
    /// 走带循环开关（tick 域）。
    pub(crate) loop_enabled: bool,
    pub(crate) loop_start_tick: u32,
    pub(crate) loop_end_tick: u32,
    /// 循环起点 chase 快照。
    pub(crate) loop_chase: Option<LoopChase>,
    /// 本块内发生循环回绕的输出帧偏移。
    pub(crate) loop_wrap_offsets: Vec<usize>,
    /// 跨块延续的循环回绕淡入剩余帧数。
    pub(crate) loop_fade_in_pending: usize,
    /// 稀疏有序 tick 派发复用的临时缓冲。
    pub(crate) order_scratch: crate::engine_render::OrderedTickScratch,
}

/// 电平表与空闲通道跳过掩码（渲染线程写、UI 读）。
pub(crate) struct MeterState {
    /// 每轨来源信号电平读数端（L/R 峰值，0..∞；共享通道混音前）。
    pub(crate) track_levels: Arc<Mutex<Vec<(f32, f32)>>>,
    /// 音频轨本块片段渲染峰值（来源轨信号，不混入通道推子/声像）。
    pub(crate) audio_track_peaks: Vec<(f32, f32)>,
    /// 空闲通道跳过的活跃掩码（每块复用，避免音频线程分配）。
    pub(crate) channel_active: Vec<bool>,
}

/// Core MIDI synthesis engine.  Owned by the renderer thread.
pub(crate) struct AudioEngine {
    /// 合成后端与音源参数。
    pub(crate) synth: SynthState,
    /// 导出/冻结运行态。
    pub(crate) export: ExportState,
    /// 混音台运行态（处理图 / 参数 / 暂存 / DSP）。
    pub(crate) mix: MixerState,
    /// 插件宿主：乐器链、insert/乐器回收队列、音频素材、乐器预览。
    pub(crate) plugins: PluginHostState,
    /// 播放时间线与模型派发状态。
    pub(crate) playback: PlaybackState,
    /// 电平表与通道活跃掩码。
    pub(crate) meter: MeterState,
    /// 当前渲染块的起始 sample：dispatch 时把 tick 域事件换算成块内 frame offset
    /// 喂乐器插件（`PluginEvent::time`）。render() 每块开头设置。
    pub(crate) block_start_sample: u64,
    /// 试听调度统一时钟：只随输出渲染块推进，与走带位置无关；
    /// 内置预览与插件预览共享同一时间原点与触发/到期判定。
    pub(crate) preview_clock: u64,
    /// 最终输出异常数值安全防线累计（整块静音次数与非有限/异常样本数）。
    pub(crate) output_safety: crate::output_guard::OutputSafetyStats,
    /// 不可变通道布局：active_mask + channel_map + num_channels。
    /// 创建后定型，若 model 结构变化必须 teardown + 重建引擎。
    pub(crate) channel_layout: ChannelLayout,
    pub(crate) sample_rate: u32,
    /// 实体 MIDI 输入实时直通状态（独立合成实例/插件透传，不跟走带）。
    pub(crate) midi_live: crate::midi_live::MidiLiveState,
}

/// 循环回绕用的控制状态快照。
pub(crate) struct LoopChase {
    pub generation: u64,
    pub start_tick: u32,
    pub states: Box<[Option<crate::channel::ChannelState>; 256]>,
    pub plugin_params: Vec<(u8, u64, u32, f32)>,
}

/// 插件预览的一条活动音符（引擎侧按统一预览时钟调度 NoteOn/NoteOff）。
pub(crate) struct PluginPreviewNote {
    /// 所属试听会话。
    pub session: crate::spawn::PreviewSession,
    /// 乐器 dense 通道索引。
    pub dense: usize,
    /// 通道内 MIDI 通道（低 4 位）。
    pub midi_channel: u8,
    pub key: u8,
    /// 1 ~ 127（发送时转 0..1）。
    pub velocity: u8,
    /// 触发位置（统一预览时钟采样；组内按 target_tick 错开）。
    pub on_sample: u64,
    /// None = 持续音（等 `PreviewEnd`）。
    pub off_sample: Option<u64>,
    /// 触发同一时刻先发给插件的目标位置控制状态（Program/Bank/CC/PB/RPN）。
    pub state_events: Vec<[u8; 3]>,
    /// 是否已发 NoteOn（未触发的音符在同会话替换/结束时直接丢弃）。
    pub triggered: bool,
}

/// 冻结离线渲染的捕获状态：目标 dense 通道的干声逐块累积。
pub(crate) struct FreezeCapture {
    pub dense: usize,
    pub left: Vec<f32>,
    pub right: Vec<f32>,
}

impl FreezeCapture {
    fn new(dense: usize) -> Self {
        Self {
            dense,
            left: Vec::new(),
            right: Vec::new(),
        }
    }
}

impl AudioEngine {
    /// 开始捕获某条 LC 的 pre-LC 干声（冻结离线渲染用）。
    pub(crate) fn begin_freeze_capture(&mut self, dense: usize) {
        self.export.freeze_capture = Some(FreezeCapture::new(dense));
    }

    /// 结束捕获并取回 PCM。未开始捕获返回 None。
    pub(crate) fn finish_freeze_capture(&mut self) -> Option<FreezeCapture> {
        self.export.freeze_capture.take()
    }

    /// 放弃捕获（取消冻结）。
    pub(crate) fn cancel_freeze_capture(&mut self) {
        self.export.freeze_capture = None;
    }
}

impl AudioEngine {
    /// 本引擎各合成器实例共享的渲染线程池（供预览/实时直通实例注入）。
    pub(crate) fn render_pool(&self) -> Option<Arc<rayon::ThreadPool>> {
        self.synth.render_pool.clone()
    }

    pub(crate) fn new(sample_rate: u32, layout: ChannelLayout) -> Self {
        Self::with_parallelism(sample_rate, layout)
    }

    /// `with_parallelism` 的并行度参数已废弃（CpuSynth 内部管理并行），
    /// 保留方法名给测试调用。
    pub(crate) fn with_parallelism(sample_rate: u32, layout: ChannelLayout) -> Self {
        yinhe_memtrace::with_tag(yinhe_memtrace::AllocTag::Audio, || {
            let compacted = layout.compacted_channels() as usize;
            let mut mixer = MixerGraph::new(ENGINE_BLOCK_FRAMES);
            mixer.resize(compacted, ENGINE_BLOCK_FRAMES, &[]);
            let render_pool = yinhe_synth::build_render_pool();
            Self {
                synth: SynthState {
                    cpu_synth: {
                        let mut cs =
                            yinhe_synth::CpuSynth::new_with_pool(sample_rate, render_pool.clone());
                        cs.set_interpolation(Interpolation::Linear.code());
                        cs.set_key_voice_limit(Some(yinhe_types::DEFAULT_KEY_VOICE_LIMIT));
                        cs.set_max_voices(crate::DEFAULT_MAX_VOICES);
                        cs
                    },
                    render_pool,
                    interpolation: Interpolation::Linear,
                    ignore_velocity: 1,
                    max_voices: crate::DEFAULT_MAX_VOICES,
                    onsets: Default::default(),
                    voice_budget: crate::voice_budget::AdaptiveVoiceBudget::new(
                        crate::DEFAULT_MAX_VOICES,
                    ),
                    preview: None,
                },
                export: ExportState {
                    export_mode: false,
                    freeze_capture: None,
                },
                mix: MixerState {
                    mixer,
                    mixer_params: MixerParams::default(),
                    scratch_l: Vec::new(),
                    scratch_r: Vec::new(),
                    event_scratch: Vec::new(),
                    channel_dsp: (0..compacted)
                        .map(|_| crate::channel_dsp::ChannelDspChain::new(sample_rate))
                        .collect(),
                },
                plugins: PluginHostState {
                    insert_returns: Vec::new(),
                    instrument_returns: Vec::new(),
                    instruments: (0..compacted).map(|_| None).collect(),
                    audio_sources: std::collections::HashMap::new(),
                    plugin_previews: Vec::new(),
                },
                playback: PlaybackState {
                    sample_position: 0,
                    loop_wrap_offset: 0,
                    current_tick: 0,
                    playing: false,
                    pause_fade_remaining: 0,
                    pause_fade_total: 0,
                    duration_samples: 0,
                    note_cursor: core::array::from_fn(|_| {
                        crate::playback_cursor::PlaybackNoteCursor::default()
                    }),
                    yin_model: None,
                    cc_events: Arc::new(Vec::new()),
                    sysex_events: Arc::new(Vec::new()),
                    sysex_cursor: 0,
                    percussion_cursor: 0,
                    device_state: crate::midi_device::DeviceState::default(),
                    cc_cursor: 0,
                    dispatched_skip: ChaseSkip::default(),
                    active_notes: BinaryHeap::new(),
                    ended_notes: Vec::new(),
                    model: None,
                    skip_track: Vec::new(),
                    skip_notes: Vec::new(),
                    dispatch_track_dense: Vec::new(),
                    am_ms: Arc::new(crate::spawn::AmMuteMap::new()),
                    am_lane_skip: Vec::new(),
                    pending_play_from_sample: None,
                    automation_density: 1,
                    midi_only_automation: false,
                    chase_generation: 0,
                    segment_start_sample: 0,
                    loop_enabled: false,
                    loop_start_tick: 0,
                    loop_end_tick: 0,
                    loop_chase: None,
                    loop_wrap_offsets: Vec::new(),
                    loop_fade_in_pending: 0,
                    order_scratch: Default::default(),
                },
                meter: MeterState {
                    track_levels: Arc::new(Mutex::new(Vec::new())),
                    audio_track_peaks: Vec::new(),
                    channel_active: Vec::new(),
                },
                block_start_sample: 0,
                preview_clock: 0,
                output_safety: crate::output_guard::OutputSafetyStats::default(),
                channel_layout: layout,
                sample_rate,
                midi_live: Default::default(),
            }
        })
    }

    /// 该轨当前是否跳过控制/SysEx 来源（手动静音）。
    pub(crate) fn control_track_skipped(&self, track: usize) -> bool {
        self.playback
            .skip_track
            .get(track)
            .copied()
            .unwrap_or(false)
    }

    /// 该轨当前是否跳过音符/音频发声（手动静音或独奏隔离）。
    pub(crate) fn note_track_skipped(&self, track: usize) -> bool {
        if self.playback.skip_notes.is_empty() {
            self.control_track_skipped(track)
        } else {
            self.playback
                .skip_notes
                .get(track)
                .copied()
                .unwrap_or(false)
        }
    }

    pub(crate) fn sample_position(&self) -> u64 {
        self.playback.sample_position
    }

    /// 最终输出安全防线累计诊断。
    pub(crate) fn output_safety(&self) -> crate::output_guard::OutputSafetyStats {
        self.output_safety
    }

    /// 记录一次最终输出坏块（已整块静音）。首次触发打一条 warning，
    /// 后续累计计数由诊断快照持续暴露，避免音频线程/实时渲染被日志刷屏。
    pub(crate) fn record_output_fault(&mut self, fault: crate::output_guard::OutputFault) {
        if fault.is_clean() {
            return;
        }
        let first = self.output_safety.muted_blocks == 0;
        self.output_safety.record(fault);
        if first {
            tracing::warn!(
                non_finite = fault.non_finite,
                abnormal = fault.abnormal,
                sample_position = self.playback.sample_position,
                "final audio output guard muted a corrupted block"
            );
        }
    }

    /// 当前 dispatch 基准 tick（renderer 发 PrepareChase / 预览时使用）。
    pub(crate) fn current_tick(&self) -> u32 {
        self.playback.current_tick
    }

    /// tick→sample（渲染段边界用）。tempo 信息来自 yin_model。
    pub(crate) fn tick_to_sample(&self, tick: u32) -> u64 {
        let Some(m) = &self.playback.yin_model else {
            return 0;
        };
        crate::audio_model::tick_to_sample(
            tick,
            &m.tempo_map.tempo_segments,
            m.tempo_map.ticks_per_beat,
            self.sample_rate as f64,
        )
    }

    /// sample→tick（块边界/seek 基准）。返回满足 `tick_to_sample(t) <= sample`
    /// 的最大 t（浮点误差已校验修正，见 `sample_to_tick`）。
    pub(crate) fn sample_to_tick(&self, sample: u64) -> u32 {
        let Some(m) = &self.playback.yin_model else {
            return 0;
        };
        crate::audio_model::sample_to_tick(
            sample,
            &m.tempo_map.tempo_segments,
            m.tempo_map.ticks_per_beat,
            self.sample_rate as f64,
        )
    }

    pub(crate) fn playing(&self) -> bool {
        self.playback.playing
    }

    /// 设置暂停/停止前的输入侧淡出帧数（由渲染线程在 pause 前调用）。
    pub(crate) fn set_pause_fade_out(&mut self, frames: usize) {
        self.playback.pause_fade_remaining = frames;
        self.playback.pause_fade_total = frames.max(1);
    }

    /// 每轨电平表共享读数端（句柄 clone 用）。
    pub(crate) fn track_levels(&self) -> Arc<Mutex<Vec<(f32, f32)>>> {
        Arc::clone(&self.meter.track_levels)
    }

    /// 发布每轨来源电平（渲染线程每块调用）。
    ///
    /// AR 轨道表回答“哪条来源轨在响”：内置音源取 `CpuSynth` 在共享通道
    /// 混音前的逐轨峰值（含轨道内效果，不含混音台通道推子/声像）；音频轨取
    /// 本轨片段信号（含片段增益/淡入淡出）；纯 CC/休止轨为 0；插件轨仅有
    /// 混合返回时不伪造逐轨峰值。MIX 通道表仍读混音台 post-fader/post-pan。
    /// 未播放或当前被静音/独奏隔离（skip_track）的轨 → 0。
    pub(crate) fn publish_track_levels(&self) {
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("Audio::TrackMeters");
        let Ok(mut g) = self.meter.track_levels.lock() else {
            return;
        };
        let Some(model) = self.playback.model.as_ref() else {
            g.clear();
            return;
        };
        let n = model.track_channels.len();
        if g.len() != n {
            g.resize(n, (0.0, 0.0));
        }
        if !self.playback.playing {
            g.fill((0.0, 0.0));
            return;
        }
        let tracks = self
            .playback
            .yin_model
            .as_ref()
            .map(|m| m.tracks.as_slice());
        for (i, slot) in g.iter_mut().enumerate() {
            if self.note_track_skipped(i) {
                *slot = (0.0, 0.0);
                continue;
            }
            let kind = tracks
                .and_then(|tracks| tracks.get(i))
                .map(|t| t.kind)
                .unwrap_or(yinhe_core::TrackKind::Midi);
            *slot = match kind {
                yinhe_core::TrackKind::Audio => self
                    .meter
                    .audio_track_peaks
                    .get(i)
                    .copied()
                    .unwrap_or((0.0, 0.0)),
                // 内置音源来源轨峰值；插件轨/纯 CC 轨没有 CPU voice → 0。
                yinhe_core::TrackKind::Midi => self.synth.cpu_synth.track_peak(i),
                yinhe_core::TrackKind::Master | yinhe_core::TrackKind::Folder => (0.0, 0.0),
            };
        }
    }

    pub(crate) fn duration_samples(&self) -> u64 {
        self.playback.duration_samples
    }

    /// 当前存活 voice 数（活跃 + 淡出；读取 CpuSynth 块末统计快照）。
    /// 导出尾音判定用它（`export.rs`）：后端切换后语义保持不变。
    pub(crate) fn voice_count(&self) -> u64 {
        self.synth.cpu_synth.voice_count() as u64
    }

    /// 复音诊断快照（活跃/淡出/分原因淘汰/起音过滤）。
    pub(crate) fn voice_stats(&self) -> yinhe_synth::VoiceStats {
        self.synth.cpu_synth.voice_stats()
    }

    /// 用户配置的全局上限（自适应预算收缩前）。
    pub(crate) fn configured_max_voices(&self) -> usize {
        self.synth.max_voices
    }

    /// 自适应预算当前生效值。
    pub(crate) fn effective_voice_budget(&self) -> usize {
        self.synth.voice_budget.effective()
    }

    /// 把每轨 LC 的 dense 映射推给 CPU 合成器。
    /// 没有 `lc` 的 Track 保持 `u32::MAX`，继续走共享 MIDI 通道。
    pub(crate) fn sync_track_lc_routing(&mut self) {
        let Some(model) = self.playback.yin_model.as_ref() else {
            return;
        };
        let count = model.tracks.len();
        let map: Vec<u32> = (0..count)
            .map(|track| self.channel_layout.track_lc_dense(track))
            .collect();
        self.synth.cpu_synth.set_track_output_dense(map.clone());
        if let Some(preview) = self.synth.preview.as_mut() {
            preview.set_track_output_dense(map);
        }
    }

    pub(crate) fn model_loaded(&self) -> bool {
        self.playback.model.is_some()
    }

    /// 是否有插件（insert/乐器）参与当前渲染。
    /// 插件的尾音无法像内置合成器那样用 voice_count 探测，导出尾音阶段据此
    /// 决定是否渲染满上限。
    pub(crate) fn has_active_plugins(&self) -> bool {
        self.mix.mixer.has_inserts() || self.plugins.instruments.iter().any(|i| i.is_some())
    }

    /// 应用统一解析后的复音上限：全局/每键、主合成器与试听预览同口径。
    pub(crate) fn set_polyphony(&mut self, limits: yinhe_types::PolyphonyLimits) {
        self.synth.max_voices = limits.global_limit();
        self.synth.cpu_synth.set_max_voices(self.synth.max_voices);
        self.synth
            .cpu_synth
            .set_key_voice_limit(limits.per_key_limit());
        if let Some(preview) = self.synth.preview.as_mut() {
            preview.set_max_voices(self.synth.max_voices);
            preview.set_key_voice_limit(limits.per_key_limit());
        }
        self.apply_live_midi_polyphony(limits);
        // 用户显式改上限：清掉自适应状态，预算回到新上限。
        self.synth.voice_budget.reset(self.synth.max_voices);
    }

    /// 实时负载反馈：按上一块的耗时/缓冲余量调整复音预算。
    ///
    /// 只在实时播放路径调用；导出/冻结/预览不经过这里。
    pub(crate) fn adapt_voice_budget(
        &mut self,
        block_elapsed: std::time::Duration,
        block_duration: std::time::Duration,
        buffer_headroom: f32,
        active_voices: usize,
    ) {
        let budget = self.synth.voice_budget.update(
            block_elapsed,
            block_duration,
            buffer_headroom,
            active_voices,
        );
        self.synth.cpu_synth.set_max_voices(budget);
    }

    /// 退出实时自适应（导出/冻结开始）：预算恢复为用户上限。
    pub(crate) fn reset_voice_budget(&mut self) {
        self.synth.voice_budget.reset(self.synth.max_voices);
        self.synth.cpu_synth.set_max_voices(self.synth.max_voices);
    }

    pub(crate) fn set_pending_play(&mut self, from_sample: u64) {
        self.playback.pending_play_from_sample = Some(from_sample);
    }

    pub(crate) fn handle_command(&mut self, cmd: AudioCommand) {
        match cmd {
            AudioCommand::Play { from_sample } => {
                self.seek_to(from_sample);
                self.playback.playing = true;
            }
            AudioCommand::Resume => self.resume(),
            AudioCommand::Pause => self.pause(),
            AudioCommand::Stop => {
                self.playback.playing = false;
                self.seek_to(0);
            }
            AudioCommand::StopTransport => self.stop_transport(),
            AudioCommand::Seek { sample } => self.seek_to(sample),
            AudioCommand::SetLoop {
                enabled,
                start_tick,
                end_tick,
            } => self.set_loop(enabled, start_tick, end_tick),
            AudioCommand::LoadModel { model } => {
                self.playback.playing = false;
                self.load_model(&model);
            }
            AudioCommand::ReloadNotes { .. } => {
                // renderer 在命令层处理（pending_reload → PrepareModel 全量重建），
                // 引擎不接受该命令——旧版直接 load_model 的路径已废弃，
                // 避免绕过 renderer 的掩码/位置管理造成语义分裂。
            }
            AudioCommand::UpdateNotes { model } => {
                // 只更新音符，不重建 cc_events，不 chase。
                // `apply_notes_only` 由 renderer 在收到 `PreparedNotes` 时调用，
                // 这里只在直接 handle_command 时退化成 load_model（测试路径）。
                self.load_model(&model);
            }
            AudioCommand::SetSynthParams { channel, params } => {
                self.apply_synth_params(channel, params);
            }
            AudioCommand::SetSoundFonts { .. } => {
                // 只有 YinheCpu。音色库由 worker 预热 key map 后经
                // `SetSoundFonts` 的异步结果路径登记。
            }
            AudioCommand::SkipTracks { skip } => {
                let old = self.playback.skip_track.clone();
                if old != skip || !self.playback.skip_notes.is_empty() {
                    self.apply_track_masks(&old, &old, &skip, &skip);
                }
            }
            AudioCommand::SetTrackMasks { masks } => {
                let old_control = self.playback.skip_track.clone();
                let old_notes = if self.playback.skip_notes.is_empty() {
                    old_control.clone()
                } else {
                    self.playback.skip_notes.clone()
                };
                self.apply_track_masks(
                    &old_control,
                    &old_notes,
                    &masks.control_skip,
                    &masks.note_skip,
                );
            }
            AudioCommand::SetAmMs { am_ms } => {
                // 直接 handle_command（测试/未来直连）也同步恢复受影响通道。
                self.set_am_ms(am_ms);
            }
            AudioCommand::SetPolyphony { limits } => {
                self.set_polyphony(limits);
            }
            AudioCommand::SetIgnoreVelocity { threshold } => {
                self.synth.ignore_velocity = threshold;
            }
            AudioCommand::SetMidiOnlyAutomation { midi_only } => {
                self.playback.midi_only_automation = midi_only;
            }
            AudioCommand::SetAutomationDensity { density } => {
                self.playback.automation_density = density.max(1);
            }
            AudioCommand::SetMixerParams { params } => self.set_mixer_params(*params),
            AudioCommand::SetNodeStrip { node, params } => {
                self.set_node_strip(node, params);
            }
            AudioCommand::SetMasterParams { params } => self.set_master_params(params),
            AudioCommand::InsertAdd {
                target,
                slot,
                processor,
            } => self.insert_add(target, slot, processor),
            AudioCommand::InsertRemove { target, slot } => self.insert_remove(target, slot),
            AudioCommand::InsertReplace {
                target,
                slot,
                processor,
            } => self.insert_replace(target, slot, processor),
            AudioCommand::SetInstrumentSlot {
                target,
                slot_id,
                processor,
            } => self.set_instrument_slot(target, slot_id, processor),
            AudioCommand::SetAudioSource { uuid, decoded } => {
                self.plugins.audio_sources.insert(uuid, decoded);
            }
            AudioCommand::RefreshLatency => self.refresh_latency(),
            // 试听预览：统一会话调度（内置预览合成器 + 乐器插件共享同一时钟）。
            AudioCommand::PreviewNotes { session, notes } => {
                self.apply_preview_notes(session, notes);
            }
            AudioCommand::PreviewEnd { session } => {
                self.end_preview_session(session);
            }
            AudioCommand::PreviewStopAll => {
                self.stop_preview_all();
            }
            AudioCommand::MidiInputTarget {
                track,
                channel,
                target_tick,
            } => {
                self.set_midi_input_target(track, channel, target_tick);
            }
            AudioCommand::MidiInputMessages { messages } => {
                self.handle_midi_input_messages(messages);
            }
            AudioCommand::MidiInputPanic => {
                self.panic_midi_input();
            }
            AudioCommand::MidiLiveQueue { rx } => {
                self.attach_live_midi_queue(rx);
            }
            // 导出由渲染器执行（导出模式状态机 + WAV 写盘），引擎层忽略。
            AudioCommand::FreezeStart { .. } => {
                // 冻结是渲染线程离线任务，引擎内不处理。
            }
            AudioCommand::ExportStart { .. } => {}
        }
    }

    /// 采样插值方式（须在加载音色库之前设置；运行中切换不追溯已加载的
    /// 音色库，重建音频/重新加载后生效）。
    pub(crate) fn set_interpolation(&mut self, interpolation: Interpolation) {
        self.synth.interpolation = interpolation;
        self.synth.cpu_synth.set_interpolation(interpolation.code());
    }
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
