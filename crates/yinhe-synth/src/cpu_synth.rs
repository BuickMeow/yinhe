//! CPU 合成器。
//!
//! 行为对齐 xsynth（`parity` 语义），与其余音源层共用：
//! - `sf_parser`：音色库解析与 (key, vel) 参数快照（`KeyInfo`）；
//! - `ChannelState`：CC/RPN/弯音/鼓组状态机；
//! - `SynthEvent`/`ControlEvent` 事件模型；
//! - `voice_params`：per-voice 参数展开（speed/增益/声像/滤波/包络）。
//!
//! - `CpuVoice::time` 用 f64（对齐 xsynth `position: f64`，长曲无漂移）；
//! - 事件按帧边界分段同步渲染；分片并行（Rayon）。

// 渐进重构：SoA 内核接入渲染路径后删除这些 allow（见模块文档）
mod voice;

use std::borrow::BorrowMut;
use std::path::PathBuf;
use std::sync::Arc;

use rayon::prelude::*;
use yinhe_mixer::ChannelBuffers;

use crate::channel_state::{ChannelState, MAX_CHANNELS, dense_channel};
use crate::cpu_synth::voice::{CpuVoice, ENV_RELEASE};
use crate::effects::TrackFx;
use crate::events::{ControlEvent, SynthEvent};
use crate::sf_parser::{self, KeyMapEntry};
use yinhe_types::{DEFAULT_KEY_VOICE_LIMIT, DEFAULT_MAX_VOICES};

/// 性能画像开关：低 2 位为成本分解模式（0=全功能；1=无滤波；2=无采样；
/// 3=只遍历），高位 `PROF_TIMING_BIT` 控制逐音符/分段详细计时。
///
/// 生产恒为 0：不创建 `Instant`、不写诊断原子，逐音符热路径只多一次
/// relaxed 读。基准/诊断显式置位 `PROF_TIMING_BIT`（见 `set_prof_timing`）。
/// 所有分解模式共享同一控制流骨架，差值即各阶段的成本占比。
pub static CPU_PROFILE_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// 详细计时使能位（`CPU_PROFILE_MODE` 的最高位）。
pub const PROF_TIMING_BIT: u8 = 0x80;
/// 成本分解模式位（低 2 位），与计时位互不影响。
const PROF_MODE_MASK: u8 = 0x03;

/// 是否启用逐音符/分段详细计时。
#[inline]
pub fn prof_timing_enabled() -> bool {
    CPU_PROFILE_MODE.load(std::sync::atomic::Ordering::Relaxed) & PROF_TIMING_BIT != 0
}

/// 显式开启/关闭详细计时；不影响成本分解模式，也不改变渲染结果。
pub fn set_prof_timing(enabled: bool) {
    use std::sync::atomic::Ordering;
    if enabled {
        CPU_PROFILE_MODE.fetch_or(PROF_TIMING_BIT, Ordering::Relaxed);
    } else {
        CPU_PROFILE_MODE.fetch_and(!PROF_TIMING_BIT, Ordering::Relaxed);
    }
}

/// 当前成本分解模式（去掉计时位）。
#[inline]
pub fn prof_mode() -> u8 {
    CPU_PROFILE_MODE.load(std::sync::atomic::Ordering::Relaxed) & PROF_MODE_MASK
}

/// 计时起点：生产路径返回 `None`，避免每次 `Instant::now`。
#[inline]
pub(crate) fn prof_start() -> Option<std::time::Instant> {
    prof_timing_enabled().then(std::time::Instant::now)
}

/// 累加诊断耗时（`start` 为 `None` 时无操作）。
#[inline]
pub(crate) fn prof_add(slot: &std::sync::atomic::AtomicU64, start: Option<std::time::Instant>) {
    if let Some(t) = start {
        slot.fetch_add(
            t.elapsed().as_nanos() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
    }
}

/// 内部耗时累计（ns）：note_on / note_off / 渲染分片循环（诊断用，测试读取）。
/// 仅当 `prof_timing_enabled()` 为真时写入，默认恒为 0。
pub static PROF_NOTE_ON_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static PROF_NOTE_OFF_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static PROF_RENDER_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// render_range 内部分解（ns）：并行 voice 渲染 / scratch 归约 / 段末收尾。
pub static PROF_PAR_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static PROF_REDUCE_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static PROF_BLOCK_END_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static PROF_ADVANCE_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static PROF_RETAIN_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static PROF_REBUILD_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// note_on 内部细分：key map 查找 / voice 构造（含 biquad 系数）/ push。
pub static PROF_ON_SELECT_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static PROF_ON_NEW_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// `trigger=release` 到期层生成耗时。
pub static PROF_DUE_RELEASE_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// 有 voice 的渲染分段数（事件切段诊断）。
pub static PROF_SEGMENTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// 分段 × voice 的 `render_block` 调用次数（每段每个 voice 一次）。
pub static PROF_VOICE_CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// 分段 × voice × 段帧数（voice-frames 总量）。
pub static PROF_VOICE_FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 清零全部诊断计时/计数（基准开始前调用）。
pub fn reset_prof_counters() {
    use std::sync::atomic::Ordering::Relaxed;
    for c in [
        &PROF_NOTE_ON_NS,
        &PROF_NOTE_OFF_NS,
        &PROF_RENDER_NS,
        &PROF_PAR_NS,
        &PROF_REDUCE_NS,
        &PROF_BLOCK_END_NS,
        &PROF_ADVANCE_NS,
        &PROF_RETAIN_NS,
        &PROF_REBUILD_NS,
        &PROF_ON_SELECT_NS,
        &PROF_ON_NEW_NS,
        &PROF_DUE_RELEASE_NS,
        &PROF_SEGMENTS,
        &PROF_VOICE_CALLS,
        &PROF_VOICE_FRAMES,
    ] {
        c.store(0, Relaxed);
    }
}
// 默认全局 voice 上限 / 每键 voice 上限见 `yinhe_types::{DEFAULT_MAX_VOICES,
// DEFAULT_KEY_VOICE_LIMIT}`。全局超限在**块末摊销淘汰**（优先已在 release/kill
// 中的 voice），淘汰走 1ms 淡出（ENV_KILL）听感无咔哒；不在 note_on 热路径
// O(V) 扫描，块内允许短暂超出（上限是软约束）。

/// Voice 存活时长直方图（诊断）：用于决定 note template 缓存前缀长度，
/// 以及估算“超过前缀需要 tail fallback”的比例。
///
/// 12 档：<1 / 1-2 / 2-5 / 5-10 / 10-20 / 20-50 / 50-100 / 100-200 /
/// 200-500 / 500-1000 / 1000-2000 / >=2000 ms。
/// `killed` 是各档里被每键/全局 voice 上限淘汰的数量。
#[derive(Clone, Default)]
pub struct VoiceLifetimeStats {
    pub buckets: [u64; 12],
    pub killed: [u64; 12],
    pub total: u64,
    pub killed_total: u64,
}

impl VoiceLifetimeStats {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn record(&mut self, age_frames: u64, sample_rate: u32, killed: bool) {
        const MS: [u64; 11] = [1, 2, 5, 10, 20, 50, 100, 200, 500, 1000, 2000];
        let ms = age_frames.saturating_mul(1000) / u64::from(sample_rate.max(1));
        let idx = MS.iter().position(|&b| ms < b).unwrap_or(11);
        self.buckets[idx] += 1;
        self.total += 1;
        if killed {
            self.killed[idx] += 1;
            self.killed_total += 1;
        }
    }
}

/// 纯 CPU 合成器。
/// 渲染并行线程数：macOS 取**性能核（P 核）数**——实测 M 系列 10 核
/// (4P+6E) 下 4 线程比 10 线程快 15~25%（E 核分片成为长尾），6~10 线程
/// 反而不如 4；其余平台用逻辑核数（不区分大小核，避免误伤全 P 核机器）。
pub fn render_thread_count() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        #[cfg(target_os = "macos")]
        if let Some(n) = std::process::Command::new("sysctl")
            .args(["-n", "hw.perflevel0.physicalcpu"])
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .and_then(|s| s.trim().parse::<usize>().ok())
            .filter(|n| *n > 0)
        {
            return n;
        }
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    })
}

mod events;
mod eviction;
mod stats;
#[cfg(test)]
mod tests;

pub use stats::VoiceStats;

pub struct CpuSynth {
    sample_rate: u32,
    /// 采样插值方式（`Interpolation::code()`；加载音色库时写入 KeyInfo）。
    interpolation: u32,
    /// 每 dense 通道的音色库条目列表（dense 即槽位）。
    /// `Arc` 共享：单音色库时直接指向进程级解析缓存，多通道零克隆。
    port_key_maps: Vec<Arc<Vec<KeyMapEntry>>>,
    channels: [ChannelState; MAX_CHANNELS],
    voices: Vec<CpuVoice>,
    /// 排序好的事件列表（NoteOn 自带 end_sample）。
    events: Vec<SynthEvent>,
    event_cursor: usize,
    /// 当前渲染位置（绝对 sample）。
    sample_position: u64,
    max_voices: usize,
    eviction_scratch: Vec<eviction::Group>,
    /// 每 (channel, key) 活跃 voice 上限（含 release 层；None = 不限制）。
    /// 默认 4；NoteOn 与 release 层生成后都会按组淘汰最弱/已释放的旧组，
    /// 单次多层音色超过上限时仍保留整组。
    key_voice_limit: Option<usize>,
    peak_voices: usize,
    /// 块内 damper 快照（voice 循环读取，避免借用冲突）。
    damper_flags: [bool; MAX_CHANNELS],
    /// 并行渲染的每分片输出 scratch（分片 × 活跃轨 × frames × 2，复用）。
    par_scratch: Vec<f32>,
    /// 音轨数（已见到的最大 track + 1）。
    track_count: usize,
    /// track → dense 通道（u8::MAX = 未登记）。
    track_channel: Vec<u8>,
    /// Track → 目标 dense 通道（每轨 LC）。`u32::MAX`/缺失 = 用共享通道。
    track_output_dense: Vec<u32>,
    /// track → 本块 slot（u16::MAX = 本块无 voice）。
    track_slot: Vec<u16>,
    /// 本块 slot → track（紧凑编号，scratch 只按活跃轨道分配）。
    slot_track: Vec<u16>,
    /// 每轨上一块的峰值 L/R（AR 电平表读取；无 voice 的轨道为 0）。
    track_peaks: Vec<(f32, f32)>,
    /// 本块有活跃 voice 的 dense 通道位图（混音台空闲通道跳过用）。
    channel_mask: [u64; 4],
    /// 每轨混音临时区（slot × frames × 2）。
    track_mix: Vec<f32>,
    /// 每 (channel, key) 的活跃 voice 索引表（MAX_CHANNELS × 128 个 Vec）。
    /// note_on/note_off/enforce 的查找从 O(V) 降为 O(layer)（成本分解实测
    /// note_on+note_off 占 91% 渲染时间）；块末 retain 后重建。
    key_indices: Vec<Vec<u32>>,
    /// 下一次 NoteOn 的层组号（同一次 NoteOn 展开的所有 voice 共享）。
    next_group: u32,
    /// 每 (channel, key) 的 note_on 次数：SFZ round-robin（`seq_*`）的轮次基准。
    seq_counters: Vec<u32>,
    /// 每 dense 通道的 `<control> set_ccN=v` 默认 CC（加载音色库时写入）。
    channel_cc_defaults: Vec<Vec<(u8, u8)>>,
    /// 每 dense 通道的 keyswitch 键区间（`sw_lokey..sw_hikey`），加载时缓存。
    sw_ranges: Vec<Vec<(u8, u8)>>,
    /// CpuSynth 使用的 rayon 池（默认线程数 = 性能核数，见 `render_thread_count`）。
    /// 可通过 [`Self::new_with_pool`] 注入共享池，避免每个实例各建一份线程池；
    /// 构建失败（资源不足）为 None，回退全局 rayon 池。
    par_pool: Option<Arc<rayon::ThreadPool>>,
    /// 每轨 SF2 效果器（合唱/混响）；发送为 0 时不创建。
    fx: Vec<Option<Box<TrackFx>>>,
    /// 每块并行处理时的临时槽位（按活跃 track slot 存放借出的效果器，复用容量）。
    fx_jobs: Vec<Option<Box<TrackFx>>>,
    /// 每轨效果尾音剩余帧数（发送停止后继续处理 4 秒）。
    fx_tail: Vec<u32>,
    /// 无 voice 的轨道处理效果尾音时的临时块（每轨 6 float/帧，可并行）。
    fx_tail_blocks: Vec<f32>,
    /// voice 存活时长直方图（诊断；每次 voice 结束一次增量，开销可忽略）。
    voice_lifetime: VoiceLifetimeStats,
    /// 声部/限声统计快照（块末随 retain 一并更新，不额外扫描）。
    voice_stats: VoiceStats,
    /// 整块快速路径派发期：kill/NoteOff 延迟到块内对应帧生效（见 CpuVoice 字段）。
    defer_events: bool,
    /// 当前 render_range 的块帧数（提前淘汰统计 voice 存活时长用）。
    current_frames: usize,
    /// 单层同帧 NoteOn 在创建 CpuVoice 前预测每键上限淘汰（可关，供回归对照）。
    early_key_reject: bool,
}

/// 创建一个标准渲染线程池（线程数 = 性能核数）。构建失败返回 None（回退全局池）。
pub fn build_render_pool() -> Option<Arc<rayon::ThreadPool>> {
    rayon::ThreadPoolBuilder::new()
        .num_threads(render_thread_count())
        .thread_name(|i| format!("yinhe-synth-{i}"))
        .build()
        .ok()
        .map(Arc::new)
}

/// 单轨合成输出的实际 dense 通道：OwnLc 轨走 home LC，其余回落源 MIDI 通道。
#[inline]
fn voice_output_dense(track_output_dense: &[u32], track: u16, channel: u8) -> usize {
    let routed = track_output_dense
        .get(track as usize)
        .copied()
        .unwrap_or(u32::MAX);
    if routed != u32::MAX {
        routed as usize
    } else {
        channel as usize
    }
}

impl CpuSynth {
    pub fn new(sample_rate: u32) -> Self {
        Self::new_with_pool(sample_rate, None)
    }

    /// 使用指定共享渲染池创建实例；`None` 时自建一个标准池（旧行为）。
    pub fn new_with_pool(sample_rate: u32, pool: Option<Arc<rayon::ThreadPool>>) -> Self {
        Self {
            sample_rate,
            interpolation: 0,
            port_key_maps: (0..MAX_CHANNELS).map(|_| Arc::new(Vec::new())).collect(),
            channels: [ChannelState::new(sample_rate); MAX_CHANNELS],
            voices: Vec::new(),
            events: Vec::new(),
            event_cursor: 0,
            sample_position: 0,
            max_voices: DEFAULT_MAX_VOICES,
            eviction_scratch: Vec::new(),
            key_voice_limit: Some(DEFAULT_KEY_VOICE_LIMIT),
            peak_voices: 0,
            damper_flags: [false; MAX_CHANNELS],
            par_scratch: Vec::new(),
            track_count: 0,
            track_channel: Vec::new(),
            track_output_dense: Vec::new(),
            track_slot: Vec::new(),
            slot_track: Vec::new(),
            track_peaks: Vec::new(),
            channel_mask: [0; 4],
            track_mix: Vec::new(),
            key_indices: vec![Vec::new(); MAX_CHANNELS * 128],
            next_group: 1,
            seq_counters: vec![0; MAX_CHANNELS * 128],
            channel_cc_defaults: vec![Vec::new(); MAX_CHANNELS],
            sw_ranges: vec![Vec::new(); MAX_CHANNELS],
            par_pool: pool.or_else(build_render_pool),
            fx: Vec::new(),
            fx_jobs: Vec::new(),
            fx_tail: Vec::new(),
            fx_tail_blocks: Vec::new(),
            voice_lifetime: VoiceLifetimeStats::default(),
            voice_stats: VoiceStats::default(),
            defer_events: false,
            current_frames: 0,
            early_key_reject: true,
        }
    }

    /// (channel, key) → 索引表槽位。
    #[inline]
    fn key_slot(channel: u8, key: u8) -> usize {
        (channel as usize) * 128 + key as usize
    }

    /// 设置采样插值方式（`Interpolation::code()`；须在加载音色库之前设置）。
    pub fn set_interpolation(&mut self, interp: u32) {
        self.interpolation = interp;
    }

    /// 加载某 dense 通道的音色库（登记 key map；CPU 无样本上传阶段）。
    pub fn load_dense_soundfonts(&mut self, dense: u32, paths: &[PathBuf]) -> Result<(), String> {
        self.load_dense_soundfonts_many(&[dense], paths)
    }

    /// 一组 dense 槽位共享同一份 key map（多库只合并一次、Arc 共享）。
    /// 逐通道调用会重复深拷贝合并整份 KeyMapEntry（每通道 128×力度层个
    /// KeyInfo），同一组 paths 时应一次登记。
    /// 走进程级缓存：worker 已预热的音色库在此只查缓存，
    /// 避免在音频线程解析 400MB 级音色库阻塞命令处理（Play 延迟数秒）。
    pub fn load_dense_soundfonts_many(
        &mut self,
        denses: &[u32],
        paths: &[PathBuf],
    ) -> Result<(), String> {
        let maps =
            crate::sf_cache::load_key_maps_merged(paths, self.sample_rate, self.interpolation)?;
        self.install_dense_key_map(denses, maps);
        Ok(())
    }

    /// 某 dense 通道当前的 key map（Arc 共享，未加载或空库返回 `None`）。
    pub fn dense_key_map(&self, dense: u32) -> Option<Arc<Vec<KeyMapEntry>>> {
        self.port_key_maps
            .get(dense as usize)
            .filter(|maps| !maps.is_empty())
            .cloned()
    }

    /// 某 dense 通道当前的工程级音源参数。
    pub fn synth_params(&self, dense: u32) -> yinhe_types::SynthParams {
        self.channels
            .get(dense as usize)
            .map(|ch| ch.synth)
            .unwrap_or_default()
    }

    /// 把已解析的 key map 登记到一组 dense 槽位。
    ///
    /// 与 [`Self::load_dense_soundfonts_many`] 共用；供独立合成实例直接复用
    /// 主引擎已加载的 key map（同一份 `Arc`，不重复解析/占用样本内存）。
    pub fn install_dense_key_map(&mut self, denses: &[u32], maps: Arc<Vec<KeyMapEntry>>) {
        // 通道默认 CC（`<control> set_ccN=v`）：必须在 note_on 之前生效。
        let cc_defaults: Vec<(u8, u8)> = maps
            .iter()
            .flat_map(|e| e.cc_defaults().iter().copied())
            .collect();
        // keyswitch 键区间（`sw_lokey..sw_hikey`）：note_on 热路径据此吞掉开关键。
        let mut sw_ranges: Vec<(u8, u8)> = Vec::new();
        for entry in maps.iter() {
            for extra in entry.extras() {
                if extra.has_sw {
                    sw_ranges.push((extra.sw_lokey, extra.sw_hikey));
                }
            }
        }
        for &dense in denses {
            let slot = dense as usize;
            if slot >= MAX_CHANNELS {
                continue;
            }
            self.port_key_maps[slot] = Arc::clone(&maps);
            self.channel_cc_defaults[slot].clear();
            if !cc_defaults.is_empty() {
                self.channel_cc_defaults[slot] = cc_defaults.clone();
                for &(cc, v) in &cc_defaults {
                    self.channels[slot].cc[cc as usize] = v;
                }
            }
            self.sw_ranges[slot].clear();
            if !sw_ranges.is_empty() {
                self.sw_ranges[slot] = sw_ranges.clone();
            }
        }
    }

    /// 是否存在尚未结束的效果尾音（合唱/混响）。
    pub fn has_fx_tails(&self) -> bool {
        self.fx_tail.iter().any(|&tail| tail > 0)
    }

    /// 批量加载事件（**要求按 sample 有序**，调用方负责），重置渲染位置到 0。
    pub fn load_events(&mut self, events: Vec<SynthEvent>) {
        debug_assert!(
            events.windows(2).all(|w| w[0].sample() <= w[1].sample()),
            "load_events 要求事件按 sample 有序（调用方负责排序）"
        );
        self.events = events;
        self.event_cursor = 0;
        self.voices.clear();
        // 声部已清空：活跃/淡出计数同步归零；累计淘汰与拒绝计数保留（UI 按基线做增量）。
        self.voice_stats.active = 0;
        self.voice_stats.fading = 0;
        // 索引表与 voices 同生命周期：不清空则残留索引在后续 note_on/off
        // 的 enforce/查找中越界（重复 load_events 必崩；与 seek 一致）。
        for v in self.key_indices.iter_mut() {
            v.clear();
        }
        self.reset_channels();
        self.reset_track_meters();
        self.sample_position = 0;
        self.apply_cc_defaults();
    }

    pub fn sample_position(&self) -> u64 {
        self.sample_position
    }

    /// 当前存活 voice 数（活跃 + 淡出，使用块末统计快照，不扫描 voices）。
    pub fn voice_count(&self) -> usize {
        self.voice_stats.alive()
    }

    /// 设置全局 voice 上限。
    pub fn set_max_voices(&mut self, max: usize) {
        self.max_voices = max;
    }

    /// 设置每 (channel, key) 活跃 voice 上限（None = 不限制）。
    pub fn set_key_voice_limit(&mut self, limit: Option<usize>) {
        self.key_voice_limit = limit;
    }

    /// 回归对照：关闭/开启单层 NoteOn 预淘汰（生产默认开启）。
    #[cfg(test)]
    pub(crate) fn set_early_key_reject(&mut self, enabled: bool) {
        self.early_key_reject = enabled;
    }

    pub fn max_voices(&self) -> usize {
        self.max_voices
    }

    pub fn key_voice_limit(&self) -> Option<usize> {
        self.key_voice_limit
    }

    pub fn peak_voices(&self) -> usize {
        self.peak_voices
    }

    /// voice 存活时长分布（诊断；用于模板缓存前缀/tail fallback 选型）。
    pub fn voice_lifetime_stats(&self) -> &VoiceLifetimeStats {
        &self.voice_lifetime
    }

    pub fn reset_voice_lifetime_stats(&mut self) {
        self.voice_lifetime.reset();
    }

    /// 最近一次块末统计快照（Copy；读取不扫描声部）。
    pub fn voice_stats(&self) -> VoiceStats {
        self.voice_stats
    }

    /// 记录过载起音筛选提前丢掉的音符数（由音频派发层回调）。
    pub fn add_rejected_onsets(&mut self, count: u64) {
        self.voice_stats.rejected_onsets = self.voice_stats.rejected_onsets.saturating_add(count);
    }

    /// 登记一个音轨的归属通道（note_on 热路径调用；只在首次/变化时扩容）。
    fn register_track(&mut self, track: u16, channel: u8) {
        let t = track as usize;
        if t >= self.track_count {
            self.track_count = t + 1;
            self.track_channel.resize(self.track_count, u8::MAX);
            self.track_slot.resize(self.track_count, u16::MAX);
            self.track_peaks.resize(self.track_count, (0.0, 0.0));
        }
        self.track_channel[t] = channel;
    }

    /// 把当前仍存活的 voice 并入"本块出过声"位图（每块渲染后调用）。
    ///
    /// 位图是**累积**的：块内结束的 voice 在 retain 时已标记（它们本块
    /// 仍写出了音频），这里再补上仍存活的 voice。调用方读完位图后必须
    /// [`Self::clear_channel_mask`]，否则下一块会保守地多算通道。
    pub fn refresh_channel_mask(&mut self) {
        for v in &self.voices {
            if v.finished() {
                continue;
            }
            let dest = voice_output_dense(&self.track_output_dense, v.track, v.channel);
            if dest < MAX_CHANNELS {
                self.channel_mask[dest / 64] |= 1u64 << (dest % 64);
            }
        }
    }

    /// 有出过声的通道位图（`refresh_channel_mask` 之后有效，调用方负责清空）。
    pub fn channel_mask(&self) -> &[u64; 4] {
        &self.channel_mask
    }

    /// 清空累积的通道位图（每块读取后调用）。
    pub fn clear_channel_mask(&mut self) {
        self.channel_mask = [0; 4];
    }

    /// 设置 Track → dense 输出通道。`u32::MAX` = 回退到共享 MIDI 通道。
    ///
    /// 只有内置音源支持按轨拆分；外部单输出插件仍走共享通道。
    pub fn set_track_output_dense(&mut self, map: Vec<u32>) {
        self.track_output_dense = map;
    }

    /// 某轨上一块的峰值 L/R（0 = 无发声）。AR 每轨电平表用。
    pub fn track_peak(&self, track: usize) -> (f32, f32) {
        self.track_peaks.get(track).copied().unwrap_or((0.0, 0.0))
    }

    /// 清空每轨峰值（每个输出块开始时调用；块内各渲染段取最大）。
    pub fn reset_track_peaks(&mut self) {
        self.track_peaks.fill((0.0, 0.0));
    }

    /// 清空轨道记账（换事件表/seek 时调用；新音符会重新登记）。
    fn reset_track_meters(&mut self) {
        self.track_count = 0;
        self.track_channel.clear();
        self.track_slot.clear();
        self.slot_track.clear();
        self.track_peaks.clear();
        self.track_mix.clear();
        self.fx.clear();
        self.fx_tail.clear();
        self.voice_lifetime.reset();
    }

    /// 为当前 voices 分配紧凑 slot，返回活跃轨道数。
    fn build_track_slots(&mut self) -> usize {
        for &t in &self.slot_track {
            let t = t as usize;
            if let Some(slot) = self.track_slot.get_mut(t) {
                *slot = u16::MAX;
            }
        }
        self.slot_track.clear();
        for v in &self.voices {
            let t = v.track as usize;
            let Some(slot) = self.track_slot.get_mut(t) else {
                continue;
            };
            if *slot == u16::MAX {
                *slot = self.slot_track.len() as u16;
                self.slot_track.push(v.track);
            }
        }
        self.slot_track.len()
    }

    /// Seek 到指定位置：清 voice、重置通道状态，并**清空事件队列**。
    ///
    /// CpuSynth 的事件由
    /// 引擎 dispatch 增量投递；seek 后引擎会从新位置重放事件，清空队列保证不重复。
    pub fn seek(&mut self, sample: u64) {
        self.sample_position = sample;
        self.events.clear();
        self.event_cursor = 0;
        self.voices.clear();
        self.voice_stats.active = 0;
        self.voice_stats.fading = 0;
        for v in self.key_indices.iter_mut() {
            v.clear();
        }
        self.reset_channels();
        self.reset_track_meters();
        self.apply_cc_defaults();
    }

    /// 重置通道状态但**保留工程级音源参数**（切歌/seek 不应丢失用户调音）。
    fn reset_channels(&mut self) {
        let synths: [yinhe_types::SynthParams; MAX_CHANNELS] =
            core::array::from_fn(|i| self.channels[i].synth);
        self.channels = [ChannelState::new(self.sample_rate); MAX_CHANNELS];
        for (ch, synth) in self.channels.iter_mut().zip(synths) {
            ch.synth = synth;
        }
    }

    /// 设置某 dense 通道的工程级音源参数（滤波器类参数实时生效）。
    pub fn set_synth_params(&mut self, dense: u32, params: yinhe_types::SynthParams) {
        if let Some(ch) = self.channels.get_mut(dense as usize)
            && ch.synth != params
        {
            ch.synth = params;
            ch.filter_dirty = true;
        }
    }

    /// 应用 chase 通道状态快照（seek 后由外部驱动；frame = 0 → 下一块开头生效）。
    pub fn apply_chase(&mut self, dense: u32, events: &[ControlEvent]) {
        for &ev in events {
            self.process_control_channel(dense as u8, ev, 0, self.sample_position);
        }
    }

    /// 存在 SFZ 演奏法切换时，宿主必须保持起音流完整，避免遗漏切换键。
    pub fn has_keyswitches(&self) -> bool {
        self.sw_ranges.iter().any(|ranges| !ranges.is_empty())
    }

    /// 投递一个事件（追加到事件队列）。`sample` 必须单调不减
    /// （引擎的 dispatch 按 tick/sample 顺序投递）；事件在渲染到其 sample
    /// 所在段起点时生效（与 GPU 的段边界语义一致）。
    pub fn send_event(&mut self, event: SynthEvent) {
        self.events.push(event);
    }

    /// 诊断/回归：事件队列首个事件的 sample（无事件返回 None）。
    pub fn debug_first_event_sample(&self) -> Option<u64> {
        self.events.first().map(|e| e.sample())
    }

    /// 诊断/回归：读取某 dense 通道的当前控制状态。
    pub fn debug_channel_probe(&self, dense: u32) -> Option<crate::channel_state::ChannelProbe> {
        self.channels.get(dense as usize).map(|c| c.debug_probe())
    }

    /// 增量渲染 `[offset, offset + frames)` 到混音台 planar 缓冲（覆盖写本段区间）。
    ///
    /// 与 `render_to_mixer` 的差异：由调用方（engine 的逐段 dispatch）提供区间，
    /// `sample_position` 按 `frames` 推进；区间起点处消费所有已到事件。
    pub fn render_range<B: BorrowMut<ChannelBuffers>>(
        &mut self,
        buffers: &mut [B],
        offset: usize,
        frames: usize,
    ) {
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("Synth::RenderRange");
        let t_prof = prof_start();
        if frames == 0 || buffers.is_empty() {
            return;
        }
        self.current_frames = frames;
        let sample_start = self.sample_position;

        // 覆盖语义：清零本段区间（与 ChannelSet::render_segment 一致）
        let n = buffers.len().min(MAX_CHANNELS);
        for buf in buffers.iter_mut().take(n) {
            let buf = buf.borrow_mut();
            buf.left[offset..offset + frames].fill(0.0);
            buf.right[offset..offset + frames].fill(0.0);
        }
        for buf in buffers.iter_mut().skip(n) {
            let buf = buf.borrow_mut();
            buf.left[offset..offset + frames].fill(0.0);
            buf.right[offset..offset + frames].fill(0.0);
        }

        for i in 0..MAX_CHANNELS {
            self.damper_flags[i] = self.channels[i].damper;
        }

        // SFZ `trigger=release`：块内到期的音符在此刻生成释放层。
        // 与 `render_block` 内部的到期释放同帧（start_offset = 到期帧），
        // 保证释放声与主音尾对齐；`release_spawned` 防重复。
        let t_due = prof_start();
        self.spawn_due_release_layers(sample_start, frames);
        prof_add(&PROF_DUE_RELEASE_NS, t_due);

        // 区间内事件调度：
        // - 仅 NoteOn/NoteOff（或无事件）：整块快速路径。先把本块全部事件按帧
        //   顺序派发，再由每个 voice 用 start_offset / 延迟 release/kill 帧在
        //   一次 render_block 里渲染整块，避免每个事件切段都重扫全部历史 voice
        //   （O(事件 × voice) 的缓存/调用开销）。
        // - 含控制事件：沿用按事件切段路径（CC/弯音/Program 的段边界语义）。
        let range_end = sample_start + frames as u64;
        let mut has_control = false;
        {
            let mut idx = self.event_cursor;
            while idx < self.events.len() && self.events[idx].sample() < range_end {
                if matches!(self.events[idx], SynthEvent::Control { .. }) {
                    has_control = true;
                    break;
                }
                idx += 1;
            }
        }
        if !has_control {
            self.defer_events = true;
            while self.event_cursor < self.events.len()
                && self.events[self.event_cursor].sample() < range_end
            {
                let ev = self.events[self.event_cursor];
                self.event_cursor += 1;
                let frame = ev
                    .sample()
                    .saturating_sub(sample_start)
                    .min(frames as u64 - 1) as u32;
                self.dispatch_event(&ev, frame, sample_start);
            }
            self.defer_events = false;
            self.apply_filter_dirty();
            self.render_range_frames(buffers, offset, 0, frames, sample_start);
        } else {
            let mut fi = 0usize;
            while fi < frames {
                let sample = sample_start + fi as u64;
                while self.event_cursor < self.events.len()
                    && self.events[self.event_cursor].sample() <= sample
                {
                    let ev = self.events[self.event_cursor];
                    self.event_cursor += 1;
                    self.dispatch_event(&ev, fi as u32, sample_start);
                }
                // CC71/74 变化：段边界统一重算该通道活跃 voice 的滤波器系数
                // （同段内多次 CC 只算一次）。
                self.apply_filter_dirty();
                let next = self
                    .events
                    .get(self.event_cursor)
                    .map(|e| e.sample())
                    .unwrap_or(u64::MAX);
                let seg_end = next.min(range_end);
                let seg = (seg_end.saturating_sub(sample) as usize).min(frames - fi);
                if seg == 0 {
                    // 同 sample 的事件已在上面消费完，next 必然 > sample；
                    // 防御性推进避免死循环（异常事件数据兜底）。
                    fi += 1;
                    continue;
                }
                self.render_range_frames(buffers, offset + fi, fi, seg, sample);
                fi += seg;
            }
        }

        // 段末：time 推进 + 清理结束 voice
        let t_end = prof_start();
        let t_adv = prof_start();
        for v in self.voices.iter_mut() {
            v.advance_block(frames as u32);
        }
        prof_add(&PROF_ADVANCE_NS, t_adv);
        let t_ret = prof_start();
        let before = self.voices.len();
        // 块内结束的 voice 本块仍写出了音频（release 尾音/整颗短音符），
        // 必须先标记通道再移除，否则混音台的空闲通道跳班会丢掉这块。
        let mut died = [0u64; 4];
        let voice_end = sample_start + frames as u64;
        let sample_rate = self.sample_rate;
        let lifetime = &mut self.voice_lifetime;
        let mut active_before = 0usize;
        // 存活数（含淡出中的 killed）在同一遍扫里统计，替代块末再一次
        // O(V) 的 `voice_count()`（voice 结构体约 400B，14336 声部时每块
        // 多扫 5.7MB 冷数据）。
        let mut alive = 0usize;
        self.voices.retain(|v| {
            if v.finished() {
                // 最后一个声部也可能在这里消失，重建时已找不到这个键。
                self.key_indices[Self::key_slot(v.channel, v.key)].clear();
                lifetime.record(v.lifetime_frames(voice_end), sample_rate, v.killed);
                // OwnLc 轨实际输出 dense 与源 MIDI 通道不同；混音台空闲跳过
                // 掩码必须标记实际写出音频的通道，否则块内结束的 voice 尾音
                // 会被整条跳过（新建工程 OwnLc 首音消失的另一半原因）。
                let c = voice_output_dense(&self.track_output_dense, v.track, v.channel);
                if c < MAX_CHANNELS {
                    died[c / 64] |= 1u64 << (c % 64);
                }
                false
            } else {
                // 已进入淡出的声部仍要渲染，但不能在下一段重复扣减预算。
                active_before += usize::from(!v.is_killed());
                alive += 1;
                true
            }
        });
        for (mask, bits) in self.channel_mask.iter_mut().zip(died) {
            *mask |= bits;
        }
        // 全局 voice 上限：块末摊销淘汰（只在超限时对活跃组分区）。
        let excess = active_before.saturating_sub(self.max_voices);
        let global_killed = if excess > 0 {
            self.evict_excess(excess)
        } else {
            0
        };
        // 淘汰把活跃声部转入淡出；alive 不变，无需再次扫描 voices。
        let active = active_before.saturating_sub(global_killed as usize);
        let fading = alive.saturating_sub(active);
        self.voice_stats.active = active;
        self.voice_stats.fading = fading;
        self.voice_stats.peak_active = self.voice_stats.peak_active.max(active);
        self.peak_voices = self.peak_voices.max(alive);
        prof_add(&PROF_RETAIN_NS, t_ret);
        let t_reb = prof_start();
        // 重建 per-key 索引表（O(V) 一次/段；保留 Vec 容量）。仅当 retain
        // 实际移除了 voice（保序搬移使旧位置失效）才需要；无结束 voice 的
        // 段跳过整轮 O(V) 清空+重填。
        if self.voices.len() != before {
            // 只清仍有声部的键，避免每个短段都写 MAX_CHANNELS × 128 个 Vec。
            for v in &self.voices {
                self.key_indices[Self::key_slot(v.channel, v.key)].clear();
            }
            for (i, v) in self.voices.iter().enumerate() {
                if !v.is_killed() {
                    self.key_indices[Self::key_slot(v.channel, v.key)].push(i as u32);
                }
            }
        }
        prof_add(&PROF_REBUILD_NS, t_reb);
        self.sample_position = sample_start + frames as u64;
        prof_add(&PROF_BLOCK_END_NS, t_end);
        prof_add(&PROF_RENDER_NS, t_prof);
        // 已消费事件周期性压缩（长播放不积累）。
        if self.event_cursor > 4096 {
            self.events.drain(..self.event_cursor);
            self.event_cursor = 0;
        }
    }

    /// 渲染一整块（offset = 0）。
    pub fn render_to_mixer<B: BorrowMut<ChannelBuffers>>(&mut self, buffers: &mut [B]) {
        let frames = buffers
            .first_mut()
            .map(|b| b.borrow_mut().left.len())
            .unwrap_or(0);
        self.render_range(buffers, 0, frames);
    }

    /// 逐帧渲染 `[fi_start, fi_start + frames)`（区间内帧坐标，voice 的
    /// `start_offset` 同坐标系），输出直接累加进目标缓冲。字段级分离借用。
    fn render_range_frames<B: BorrowMut<ChannelBuffers>>(
        &mut self,
        buffers: &mut [B],
        out_offset: usize,
        fi_start: usize,
        frames: usize,
        sample_start: u64,
    ) {
        if frames == 0 {
            return;
        }
        #[cfg(feature = "tracy")]
        let _span = tracy_client::span!("Synth::VoiceFrames");
        // 并行策略：voice 按物理顺序 `par_chunks_mut` 分片（分片间 voice 数相同、
        // 单 voice 工作量近似 → 天然负载均衡，不依赖通道分布，黑乐谱通道集中
        // 也不失衡）。每分片累加到私有 scratch（分片 × 活跃轨 × 帧 × 6：
        // 干声 L/R + 合唱 L/R + 混响 L/R），随后按轨归约、跑效果、汇总进通道。
        let k = self.build_track_slots();
        if k == 0 || self.voices.is_empty() {
            self.process_fx_tails(buffers, out_offset, frames);
            return;
        }
        let threads = self
            .par_pool
            .as_ref()
            .map(|p| p.current_num_threads())
            .unwrap_or_else(rayon::current_num_threads)
            .max(1);
        let chunk = self.voices.len().div_ceil(threads).max(1);
        let n_chunks = self.voices.len().div_ceil(chunk);
        let channels = buffers.len().min(MAX_CHANNELS);
        let stride = k * frames * 6;
        self.par_scratch.clear();
        self.par_scratch.resize(n_chunks * stride, 0.0);

        if prof_timing_enabled() {
            use std::sync::atomic::Ordering::Relaxed;
            PROF_SEGMENTS.fetch_add(1, Relaxed);
            PROF_VOICE_CALLS.fetch_add(self.voices.len() as u64, Relaxed);
            PROF_VOICE_FRAMES.fetch_add((self.voices.len() as u64) * frames as u64, Relaxed);
        }
        let damper_flags = self.damper_flags;
        let track_slot = &self.track_slot;
        let profile_mode = prof_mode();
        // 非规格化数抑制：MXCSR 是 per-thread，rayon worker 在闭包内各自设置
        // （幂等；黑乐谱长尾衰减到 -100dB 后 x86 denormal 会拖慢 10~100 倍）。
        crate::denormals::enable_flush_denormals();
        let t_par = prof_start();
        let run = |voices: &mut [CpuVoice], scratch: &mut [f32]| {
            voices
                .par_chunks_mut(chunk)
                .zip(scratch.par_chunks_mut(stride))
                .for_each(|(voices, out)| {
                    crate::denormals::enable_flush_denormals();
                    // 块级渲染：每 voice 一次调用（到期释放在 render_block 内按
                    // 包络切片边界应用，无逐帧 O(V×frames) 扫描）。
                    for v in voices.iter_mut() {
                        if v.channel as usize >= channels {
                            // 防御：事件通道应 < buffers.len()（调用方按 layout 分配）
                            continue;
                        }
                        let Some(slot) = track_slot.get(v.track as usize).copied() else {
                            continue;
                        };
                        if slot == u16::MAX {
                            continue;
                        }
                        let damper = damper_flags[v.channel as usize];
                        let base = slot as usize * frames * 6;
                        let out = &mut out[base..base + frames * 6];
                        v.render_block(out, frames, fi_start, sample_start, damper, profile_mode);
                    }
                });
        };
        match self.par_pool.as_ref() {
            Some(pool) => pool.install(|| run(&mut self.voices, &mut self.par_scratch)),
            None => run(&mut self.voices, &mut self.par_scratch),
        }
        prof_add(&PROF_PAR_NS, t_par);

        // 归约：分片 scratch → 每轨（slot）合计。
        let t_red = prof_start();
        self.track_mix.clear();
        self.track_mix.resize(stride, 0.0);
        for b in 0..n_chunks {
            let base = b * stride;
            let src = &self.par_scratch[base..base + stride];
            for (dst, &v) in self.track_mix.iter_mut().zip(src) {
                *dst += v;
            }
        }

        // 每轨：运行效果器（有发送或尾音未结束时）→ 峰值 → 汇总进所属通道。
        // 独立轨道的效果状态互不相交：先把需处理的效果器借到 fx_jobs，再按
        // 槽位并行处理（只有 1 个效果任务时直接顺序跑，避免每块 Rayon 开销），
        // 最后按原顺序写回状态、取峰值并汇总进所属通道。
        let n = channels;
        let sr = self.sample_rate;
        if self.fx_jobs.len() < k {
            self.fx_jobs.resize_with(k, || None);
        }
        let mut fx_count = 0usize;
        let mut single_slot = None;
        for slot in 0..k {
            let track = self.slot_track[slot] as usize;
            let base = slot * frames * 6;
            let block = &self.track_mix[base..base + frames * 6];
            let send_present = has_effect_send(block);
            let tail = self.fx_tail.get(track).copied().unwrap_or(0);
            if send_present || tail > 0 {
                if self.fx.len() <= track {
                    self.fx.resize_with(track + 1, || None);
                    self.fx_tail.resize(track + 1, 0);
                }
                let state = self.fx[track]
                    .take()
                    .unwrap_or_else(|| Box::new(TrackFx::new(sr)));
                self.fx_jobs[slot] = Some(state);
                fx_count += 1;
                single_slot = Some(slot);
                self.fx_tail[track] = if send_present {
                    sr.saturating_mul(4)
                } else {
                    tail.saturating_sub(frames as u32)
                };
            } else {
                self.fx_jobs[slot] = None;
            }
        }
        if fx_count > 1 {
            let per_track = frames * 6;
            let stride_jobs = &mut self.fx_jobs[..k];
            let mix = &mut self.track_mix[..k * per_track];
            if let Some(pool) = self.par_pool.as_ref() {
                pool.install(|| {
                    mix.par_chunks_mut(per_track)
                        .zip(stride_jobs.par_iter_mut())
                        .for_each(|(block, state)| {
                            if let Some(fx) = state.as_mut() {
                                fx.process(block, frames);
                            }
                        });
                });
            } else {
                mix.par_chunks_mut(per_track)
                    .zip(stride_jobs.par_iter_mut())
                    .for_each(|(block, state)| {
                        if let Some(fx) = state.as_mut() {
                            fx.process(block, frames);
                        }
                    });
            }
        } else if let Some(slot) = single_slot {
            let base = slot * frames * 6;
            let block = &mut self.track_mix[base..base + frames * 6];
            if let Some(fx) = self.fx_jobs[slot].as_mut() {
                fx.process(block, frames);
            }
        }
        for slot in 0..k {
            let track = self.slot_track[slot] as usize;
            if let Some(fx) = self.fx_jobs[slot].take() {
                self.fx[track] = Some(fx);
            }
            let ch = self.track_channel[track] as usize;
            let routed = self
                .track_output_dense
                .get(track)
                .copied()
                .unwrap_or(u32::MAX);
            let dest = if routed != u32::MAX {
                routed as usize
            } else {
                ch
            };
            let base = slot * frames * 6;
            let block = &mut self.track_mix[base..base + frames * 6];
            let (mut peak_l, mut peak_r) = (0.0f32, 0.0f32);
            if dest < n {
                let buf = buffers[dest].borrow_mut();
                for i in 0..frames {
                    let l = block[i * 6];
                    let r = block[i * 6 + 1];
                    buf.left[out_offset + i] += l;
                    buf.right[out_offset + i] += r;
                    peak_l = peak_l.max(l.abs());
                    peak_r = peak_r.max(r.abs());
                }
            } else {
                for i in 0..frames {
                    peak_l = peak_l.max(block[i * 6].abs());
                    peak_r = peak_r.max(block[i * 6 + 1].abs());
                }
            }
            if let Some(slot_peak) = self.track_peaks.get_mut(track) {
                // 一个输出块内会按事件切成很多段：峰值取整块最大，
                // 不能只保留最后一段（否则段末无 voice 时表会瞬间掉 0）。
                slot_peak.0 = slot_peak.0.max(peak_l);
                slot_peak.1 = slot_peak.1.max(peak_r);
            }
        }
        self.process_fx_tails(buffers, out_offset, frames);
        prof_add(&PROF_REDUCE_NS, t_red);
    }

    /// 没有 voice 的轨道：继续跑效果尾音（发送停止后 4 秒）。
    ///
    /// 各轨效果状态独立：多条尾音轨并行处理到各自临时块，再按轨道顺序
    /// 汇总进通道，累加顺序与逐轨串行完全一致。
    fn process_fx_tails<B: BorrowMut<ChannelBuffers>>(
        &mut self,
        buffers: &mut [B],
        out_offset: usize,
        frames: usize,
    ) {
        if self.fx.is_empty() || frames == 0 {
            return;
        }
        let tail_count = (0..self.fx.len())
            .filter(|&t| {
                self.fx[t].is_some()
                    && self.fx_tail.get(t).copied().unwrap_or(0) > 0
                    && self.track_slot.get(t).copied().unwrap_or(u16::MAX) == u16::MAX
            })
            .count();
        if tail_count == 0 {
            return;
        }
        let stride = frames * 6;
        let need = self.fx.len() * stride;
        if self.fx_tail_blocks.len() < need {
            self.fx_tail_blocks.resize(need, 0.0);
        }
        let tail_blocks = &mut self.fx_tail_blocks[..need];
        let process_job = |state: &mut Option<Box<TrackFx>>, block: &mut [f32]| {
            block.fill(0.0);
            if let Some(fx) = state.as_mut() {
                fx.process(block, frames);
            }
        };
        if tail_count == 1 {
            for track in 0..self.fx.len() {
                if self.fx[track].is_some()
                    && self.fx_tail[track] > 0
                    && self.track_slot.get(track).copied().unwrap_or(u16::MAX) == u16::MAX
                {
                    process_job(
                        &mut self.fx[track],
                        &mut tail_blocks[track * stride..(track + 1) * stride],
                    );
                    break;
                }
            }
        } else {
            let fx = &mut self.fx;
            let tails = &self.fx_tail;
            let track_slot = &self.track_slot;
            let mut run = || {
                fx.par_iter_mut()
                    .zip(tail_blocks.par_chunks_mut(stride))
                    .enumerate()
                    .for_each(|(track, (state, block))| {
                        let inactive =
                            track_slot.get(track).copied().unwrap_or(u16::MAX) == u16::MAX;
                        let has_tail = tails.get(track).copied().unwrap_or(0) > 0;
                        if has_tail && inactive {
                            process_job(state, block);
                        }
                    });
            };
            if let Some(pool) = self.par_pool.as_ref() {
                pool.install(run);
            } else {
                run();
            }
        }
        let channels = buffers.len().min(MAX_CHANNELS);
        for track in 0..self.fx.len() {
            if self.fx[track].is_none()
                || self.fx_tail[track] == 0
                || self.track_slot.get(track).copied().unwrap_or(u16::MAX) != u16::MAX
            {
                continue;
            }
            let block = &tail_blocks[track * stride..(track + 1) * stride];
            let ch = self.track_channel.get(track).copied().unwrap_or(u8::MAX) as usize;
            let routed = self
                .track_output_dense
                .get(track)
                .copied()
                .unwrap_or(u32::MAX);
            let dest = if routed != u32::MAX {
                routed as usize
            } else {
                ch
            };
            let mut peak_l = 0.0f32;
            let mut peak_r = 0.0f32;
            if dest < channels {
                let buf = buffers[dest].borrow_mut();
                for i in 0..frames {
                    let l = block[i * 6];
                    let r = block[i * 6 + 1];
                    buf.left[out_offset + i] += l;
                    buf.right[out_offset + i] += r;
                    peak_l = peak_l.max(l.abs());
                    peak_r = peak_r.max(r.abs());
                }
            } else {
                for i in 0..frames {
                    peak_l = peak_l.max(block[i * 6].abs());
                    peak_r = peak_r.max(block[i * 6 + 1].abs());
                }
            }
            if let Some(slot_peak) = self.track_peaks.get_mut(track) {
                slot_peak.0 = slot_peak.0.max(peak_l);
                slot_peak.1 = slot_peak.1.max(peak_r);
            }
            self.fx_tail[track] = self.fx_tail[track].saturating_sub(frames as u32);
        }
    }
}

/// 每帧依次为干声、合唱、混响的左右声道。
fn has_effect_send(block: &[f32]) -> bool {
    block
        .as_chunks::<6>()
        .0
        .iter()
        .any(|frame| frame[2..].iter().any(|v| v.abs() > 1e-7))
}
