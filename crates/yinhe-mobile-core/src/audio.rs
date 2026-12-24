//! 音频播放：CPAL 输出 + `yinhe-synth` CPU 合成。
//!
//! - 音频惰性初始化：首次播放/加载文档时创建，失败只记日志（无音频设备时静默降级）。
//! - 音色库：`SetSoundFonts`（0..16 源通道共用同一库）。没有音色库时播放无声，
//!   但时钟/光标/调度照常工作（引擎语义如此）。
//! - 位置回读：`sample_position() / sample_rate` 秒数 → tick（tempo_map 二分）。
//! - 锁顺序约定：`scene` → `audio`（本模块内不反向嵌套）。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use yinhe_audio::channel_layout::ChannelLayout;
use yinhe_audio::export::{ExportProgress, WavBitDepth};
use yinhe_audio::{AudioCommand, CpalAudioHandle};
use yinhe_core::YinModel;
use yinhe_editor_core::{Profile, engine_mixer_params};
use yinhe_mixer::MixerParams;
use yinhe_types::Interpolation;

use crate::scene;

struct AudioState {
    handle: CpalAudioHandle,
    /// 当前音频引擎的通道布局（定型后不可变；不覆盖新 model 时重建引擎）。
    layout: ChannelLayout,
    /// 最近一次下发给引擎的混音参数（重建引擎后要重新下发）。
    ///
    /// 混音图里每个通道都必须通过 Master send 才出声；移动端没有混音台，
    /// 但仍需要这份中性化（每通道 0 dB 直连 Master）的参数。
    mixer_params: MixerParams,
    /// 暂停/停止时的光标 tick（播放中由 sample_position 换算）。
    cursor_tick: f64,
    /// 最近一次已真正下发的音色库路径列表（避免重复解析）。
    sf_sent: Option<Vec<String>>,
    /// 轨道 mute/solo 掩码（重建引擎后重发；空 = 不跳过任何轨道）。
    skip: Vec<bool>,
    /// 平滑播放位置：cpal 回调按 buffer 整块推进 `sample_position`，
    /// 直接读会让跟随滚动/播放头以 20~50ms 为台阶跳动。这里用墙钟在两次
    /// 回读之间插值，且不超过已被渲染进 ring 的位置（producer）。
    smooth_sample: u64,
    smooth_raw: u64,
    smooth_at: Option<Instant>,
    /// 移动端 PR 试听会话（同一连续手势复用，stop 时结束）。
    preview_session: Option<u64>,
    preview_next_session: u64,
}

impl AudioState {
    /// 平滑后的采样位置（单调、不越过 producer）。仅在播放时外推。
    fn smooth_sample_position(&mut self) -> u64 {
        let raw = self.handle.handle.sample_position();
        let now = Instant::now();
        if !self.handle.handle.is_playing() {
            self.smooth_raw = raw;
            self.smooth_sample = raw;
            self.smooth_at = Some(now);
            return raw;
        }
        let producer = self.handle.handle.producer_sample_position();
        // 首次、seek 回退或暂停恢复：用 (raw, producer) 较小者作为基准。
        // seek 时 producer 已切到新位置，而 raw 要等下一次回调才更新；
        // 取较小值可以避免播放头先画在旧位置一帧。
        if self.smooth_at.is_none() || raw < self.smooth_raw {
            let base = raw.min(producer);
            self.smooth_raw = raw;
            self.smooth_sample = base;
            self.smooth_at = Some(now);
            return base;
        }
        if raw != self.smooth_raw {
            // 回调刚推进：以新 raw 为基准，但绝不回退（避免播放头抽动一帧）。
            self.smooth_raw = raw;
            self.smooth_at = Some(now);
            self.smooth_sample = self.smooth_sample.max(raw).min(producer.max(raw));
        } else if let Some(t0) = self.smooth_at {
            let dt = (now - t0).as_secs_f64().min(0.1);
            let est = raw.saturating_add((dt * f64::from(self.handle.sample_rate)) as u64);
            self.smooth_sample = self.smooth_sample.max(est).min(producer.max(raw));
        }
        self.smooth_sample
    }

    /// 丢弃插值状态：seek/播放/暂停后下一帧从新的音频位置重新起算。
    fn reset_smooth(&mut self) {
        self.smooth_at = None;
        self.smooth_raw = 0;
        self.smooth_sample = 0;
    }
}

/// 全局音色库条目：设置页可拖动排序 / 启用停用。
///
/// 顺序即优先级：列表靠前的库先被查询，命中即覆盖靠后的库
/// （内置合成器按路径列表顺序合并加载 key map）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SoundfontEntry {
    pub path: String,
    pub enabled: bool,
}

/// 音频参数（设置页可调；max_voices=0 自动，buffer_size=0 设备默认）。
#[derive(Clone, Copy)]
pub struct AudioSettings {
    pub max_voices: u32,
    pub buffer_size: u32,
    pub ignore_velocity: u8,
    /// 允许新音符/移动后的音符与其他音符重叠（关闭后复用桌面端拦截策略）。
    pub allow_overlapping_notes: bool,
    /// 卷帘背景显示 C 音名（C3/C4…）。
    pub show_keyboard_labels: bool,
    /// 播放时视口跟随播放头（居中跟随）。
    pub follow_playhead: bool,
    /// 进入主页时暂停播放。
    pub pause_on_home: bool,
    /// 退出应用（切后台）时暂停播放。
    pub pause_on_exit: bool,
    /// 定时把脏文档备份到应用私有目录（崩溃恢复用）。
    pub auto_save_enabled: bool,
    /// 导出音频时写入歌曲信息（关闭 = 隐私/省空间）。
    pub export_audio_metadata: bool,
    /// PR 音符力度显示方式：0=底部向上，1=从左向右，2=深浅颜色。
    pub velocity_fill_mode: u32,
    /// AR 事件行掩码：bit0=marker、bit1=meter、bit2=key、bit3=chord（暂不提供入口）、
    /// bit4=lyrics、bit5=tempo。
    pub event_rows_ar: u32,
    /// PR 事件行掩码（含义同 `event_rows_ar`）。
    pub event_rows_pr: u32,
    /// PR 音域键数（88/128/256）：跨会话记住，打开工程时恢复。
    pub pr_key_count: u32,
}

/// “自动复音”的平台默认值。
///
/// 引擎的 `DEFAULT_MAX_VOICES=14336` 是桌面级上限；移动端黑乐谱峰值段
/// 即使 1024 也可能让合成线程超过 512 帧的实时预算，因此 Android/鸿蒙的
/// 自动档收敛到 512，给调度留余量。用户仍可在设置里手动选 256/512/1024。
fn auto_max_voices() -> usize {
    if cfg!(any(target_os = "android", target_env = "ohos")) {
        512
    } else {
        yinhe_audio::DEFAULT_MAX_VOICES
    }
}

/// 事件行默认全部关闭（与桌面 `EventRowsState::default` 一致），
/// 用户开启后按 settings.txt 的选择恢复。
const DEFAULT_EVENT_ROWS: u32 = 0;

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            max_voices: 512,
            buffer_size: 2048,
            ignore_velocity: 1,
            allow_overlapping_notes: false,
            show_keyboard_labels: true,
            follow_playhead: true,
            pause_on_home: false,
            pause_on_exit: false,
            auto_save_enabled: true,
            export_audio_metadata: true,
            velocity_fill_mode: 0,
            event_rows_ar: DEFAULT_EVENT_ROWS,
            event_rows_pr: DEFAULT_EVENT_ROWS,
            pr_key_count: 128,
        }
    }
}

static AUDIO_SETTINGS: OnceLock<Mutex<AudioSettings>> = OnceLock::new();

fn settings_slot() -> &'static Mutex<AudioSettings> {
    AUDIO_SETTINGS.get_or_init(|| Mutex::new(AudioSettings::default()))
}

/// 后台 WAV 导出会话：渲染线程写 `path`，Flutter 轮询进度/取消。
struct ExportSession {
    progress: Arc<Mutex<ExportProgress>>,
    cancel: Arc<AtomicBool>,
    /// 成功完成后要写入的 WAV 元数据（路径 + 发起时快照）。
    tags: Option<(PathBuf, yinhe_core::SongInfo)>,
}

static EXPORT_SESSION: OnceLock<Mutex<Option<ExportSession>>> = OnceLock::new();

fn export_slot() -> &'static Mutex<Option<ExportSession>> {
    EXPORT_SESSION.get_or_init(|| Mutex::new(None))
}

/// 开始导出 WAV；返回 1 = 已开始，0 = 无工程/音频不可用/正在导出。
pub fn start_export(path: &str, bit_depth: i32) -> i32 {
    if !ensure_audio() {
        return 0;
    }
    let Ok(mut slot) = export_slot().lock() else {
        return 0;
    };
    if slot
        .as_ref()
        .is_some_and(|s| s.progress.lock().map(|p| !p.finished).unwrap_or(false))
    {
        return 0;
    }
    let progress = ExportProgress::new();
    if let Ok(mut p) = progress.lock() {
        p.reset();
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let tags = if settings().export_audio_metadata {
        crate::scene::scene()
            .lock()
            .ok()
            .and_then(|s| {
                s.document
                    .as_ref()
                    .map(|d| yinhe_core::SongInfo::from_meta(&d.data.model.meta))
            })
            .map(|info| (PathBuf::from(path), info))
    } else {
        None
    };
    let bit_depth = match bit_depth {
        24 => WavBitDepth::Bit24,
        32 => WavBitDepth::Bit32Float,
        _ => WavBitDepth::Bit16,
    };
    let Some(mut guard) = lock_audio() else {
        return 0;
    };
    let Some(st) = guard.as_mut() else {
        return 0;
    };
    // 采样率固定为当前设备采样率（插件按设备采样率激活）。
    st.handle.handle.send(AudioCommand::ExportStart {
        path: PathBuf::from(path),
        bit_depth,
        progress: Arc::clone(&progress),
        cancel: Arc::clone(&cancel),
        pause: Arc::new(AtomicBool::new(false)),
    });
    *slot = Some(ExportSession {
        progress,
        cancel,
        tags,
    });
    1
}

fn json_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', " ")
}

/// 导出进度 JSON：state 0=无会话、1=导出中、2=完成、3=失败。
pub fn export_progress_json() -> String {
    let Ok(mut slot) = export_slot().lock() else {
        return "{\"state\":0}".into();
    };
    let Some(session) = slot.as_mut() else {
        return "{\"state\":0}".into();
    };
    let (state, progress, status, error) = {
        let Ok(p) = session.progress.lock() else {
            return "{\"state\":0}".into();
        };
        let state = if p.finished {
            if p.error.is_some() { 3 } else { 2 }
        } else {
            1
        };
        (
            state,
            p.progress.clamp(0.0, 1.0),
            p.status.clone(),
            p.error.clone().unwrap_or_default(),
        )
    };
    if state == 2
        && let Some((path, info)) = session.tags.take()
        && let Err(e) = yinhe_audio::export::write_wav_info_tags(
            &path,
            &info,
            yinhe_midi::MidiImportEncoding::Utf8,
        )
    {
        log::warn!("写入 WAV 元数据失败: {e}");
    }
    format!(
        "{{\"state\":{},\"progress\":{:.4},\"status\":\"{}\",\"error\":\"{}\"}}",
        state,
        progress,
        json_escape(&status),
        json_escape(&error)
    )
}

pub fn cancel_export() {
    if let Ok(slot) = export_slot().lock()
        && let Some(session) = slot.as_ref()
    {
        session.cancel.store(true, Ordering::Relaxed);
    }
}

/// 当前音频设置。
pub fn settings() -> AudioSettings {
    settings_slot().lock().map(|g| *g).unwrap_or_default()
}

/// 应用音频设置：复音/忽略力度立即下发；buffer_size 下次音频初始化生效。
pub fn set_settings(max_voices: u32, buffer_size: u32, ignore_velocity: u8) {
    if let Ok(mut g) = settings_slot().lock() {
        let allow_overlapping_notes = g.allow_overlapping_notes;
        let show_keyboard_labels = g.show_keyboard_labels;
        let follow_playhead = g.follow_playhead;
        let pause_on_home = g.pause_on_home;
        let pause_on_exit = g.pause_on_exit;
        let auto_save_enabled = g.auto_save_enabled;
        let export_audio_metadata = g.export_audio_metadata;
        let velocity_fill_mode = g.velocity_fill_mode;
        let event_rows_ar = g.event_rows_ar;
        let event_rows_pr = g.event_rows_pr;
        let pr_key_count = g.pr_key_count;
        *g = AudioSettings {
            max_voices,
            buffer_size,
            ignore_velocity,
            allow_overlapping_notes,
            show_keyboard_labels,
            follow_playhead,
            pause_on_home,
            pause_on_exit,
            auto_save_enabled,
            export_audio_metadata,
            velocity_fill_mode,
            event_rows_ar,
            event_rows_pr,
            pr_key_count,
        };
    }
    let Some(mut guard) = lock_audio() else {
        return;
    };
    let Some(st) = guard.as_mut() else {
        return;
    };
    apply_runtime_settings(st);
}

/// 音符编辑设置（设置页回显；与音频参数共用 settings 快照）。
pub fn set_allow_overlapping_notes(allow: bool) {
    if let Ok(mut g) = settings_slot().lock() {
        g.allow_overlapping_notes = allow;
    }
}

/// 卷帘背景音名开关。
pub fn set_show_keyboard_labels(show: bool) {
    if let Ok(mut g) = settings_slot().lock() {
        g.show_keyboard_labels = show;
    }
}

pub fn show_keyboard_labels() -> bool {
    settings().show_keyboard_labels
}

/// PR 音符力度显示方式（0=底部向上，1=从左向右，2=深浅颜色）。
pub fn set_velocity_fill_mode(mode: u32) {
    if let Ok(mut g) = settings_slot().lock() {
        g.velocity_fill_mode = mode.min(2);
    }
}

pub fn velocity_fill_mode() -> u32 {
    settings().velocity_fill_mode
}

/// PR 音域键数（88/128/256），跨会话持久化；其他值忽略。
pub fn set_pr_key_count(count: u32) {
    if matches!(count, 88 | 128 | 256)
        && let Ok(mut g) = settings_slot().lock()
    {
        g.pr_key_count = count;
    }
}

pub fn pr_key_count() -> u16 {
    settings().pr_key_count as u16
}

/// 事件行掩码（view: 0=AR，1=PR）。
pub fn event_rows_mask(view: u32) -> u32 {
    let s = settings();
    if view == 0 {
        s.event_rows_ar
    } else {
        s.event_rows_pr
    }
}

/// 写入事件行掩码（只保留低 5 位：marker/meter/key/chord/lyrics）。
pub fn set_event_rows_mask(view: u32, mask: u32) {
    if let Ok(mut g) = settings_slot().lock() {
        if view == 0 {
            g.event_rows_ar = mask & 0b11_1111;
        } else {
            g.event_rows_pr = mask & 0b11_1111;
        }
    }
}

/// 播放时视口跟随播放头。
pub fn set_follow_playhead(on: bool) {
    if let Ok(mut g) = settings_slot().lock() {
        g.follow_playhead = on;
    }
}

pub fn follow_playhead() -> bool {
    settings().follow_playhead
}

pub fn set_pause_on_home(on: bool) {
    if let Ok(mut g) = settings_slot().lock() {
        g.pause_on_home = on;
    }
}

pub fn pause_on_home() -> bool {
    settings().pause_on_home
}

pub fn set_pause_on_exit(on: bool) {
    if let Ok(mut g) = settings_slot().lock() {
        g.pause_on_exit = on;
    }
}

pub fn pause_on_exit() -> bool {
    settings().pause_on_exit
}

/// 自动保存开关。
pub fn set_auto_save_enabled(on: bool) {
    if let Ok(mut s) = settings_slot().lock() {
        s.auto_save_enabled = on;
    }
}

pub fn auto_save_enabled() -> bool {
    settings().auto_save_enabled
}

/// 导出音频是否写入歌曲信息。
pub fn set_export_audio_metadata(on: bool) {
    if let Ok(mut s) = settings_slot().lock() {
        s.export_audio_metadata = on;
    }
}

pub fn export_audio_metadata() -> bool {
    settings().export_audio_metadata
}

/// 音频设置 JSON（设置页回显）。
pub fn settings_json() -> String {
    let s = settings();
    format!(
        "{{\"max_voices\":{},\"buffer_size\":{},\"ignore_velocity\":{},\"allow_overlapping_notes\":{},\"show_keyboard_labels\":{},\"follow_playhead\":{},\"pause_on_home\":{},\"pause_on_exit\":{},\"auto_save\":{},\"export_audio_metadata\":{},\"velocity_fill_mode\":{},\"event_rows_ar\":{},\"event_rows_pr\":{}}}",
        s.max_voices,
        s.buffer_size,
        s.ignore_velocity,
        s.allow_overlapping_notes,
        s.show_keyboard_labels,
        s.follow_playhead,
        s.pause_on_home,
        s.pause_on_exit,
        s.auto_save_enabled,
        s.export_audio_metadata,
        s.velocity_fill_mode,
        s.event_rows_ar,
        s.event_rows_pr
    )
}

fn apply_runtime_settings(st: &AudioState) {
    let cfg = settings();
    // 移动端没有独立的每键上限设置，沿用合成器默认 4；
    // 全局 0 按移动端默认上限（512）解析，与桌面共用同一配置解析路径。
    let limits = yinhe_types::PolyphonyConfig::from_raw(
        yinhe_types::DEFAULT_KEY_VOICE_LIMIT as u32,
        cfg.max_voices,
    )
    .resolve(auto_max_voices());
    st.handle.handle.send(AudioCommand::SetPolyphony { limits });
    st.handle.handle.send(AudioCommand::SetIgnoreVelocity {
        threshold: cfg.ignore_velocity,
    });
}

static AUDIO: OnceLock<Mutex<Option<AudioState>>> = OnceLock::new();
static SOUNDFONTS: OnceLock<Mutex<Vec<SoundfontEntry>>> = OnceLock::new();
/// 已下发给引擎的循环状态；引擎重建后清空，下一帧强制重发。
static LOOP_SENT: OnceLock<Mutex<Option<(bool, u32, u32)>>> = OnceLock::new();

fn state_slot() -> &'static Mutex<Option<AudioState>> {
    AUDIO.get_or_init(|| Mutex::new(None))
}

fn loop_sent_slot() -> &'static Mutex<Option<(bool, u32, u32)>> {
    LOOP_SENT.get_or_init(|| Mutex::new(None))
}

/// 同步走带循环到音频引擎。区间无效时按关闭处理。
///
/// 只在状态变化时下发；引擎尚未创建时保留 `None`，等首次播放后补发。
pub fn sync_loop(enabled: bool, start_tick: u32, end_tick: u32) {
    let enabled = enabled && end_tick > start_tick;
    let state = (enabled, start_tick, end_tick);
    // 锁顺序 audio → loop_sent，与 spawn_audio 内重置缓存一致，避免反向等待。
    let Some(mut guard) = lock_audio() else {
        return;
    };
    let Some(st) = guard.as_mut() else {
        return;
    };
    let Ok(mut sent) = loop_sent_slot().lock() else {
        return;
    };
    if *sent == Some(state) {
        return;
    }
    st.handle.handle.send(AudioCommand::SetLoop {
        enabled,
        start_tick,
        end_tick,
    });
    *sent = Some(state);
}

fn soundfonts_slot() -> &'static Mutex<Vec<SoundfontEntry>> {
    SOUNDFONTS.get_or_init(|| Mutex::new(Vec::new()))
}

/// 当前全局音色库表（顺序 = 优先级）。
pub fn soundfonts() -> Vec<SoundfontEntry> {
    soundfonts_slot()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

/// 已启用音色库路径（按表顺序；未启用不参与播放）。
pub fn enabled_soundfonts() -> Vec<String> {
    soundfonts()
        .into_iter()
        .filter(|e| e.enabled)
        .map(|e| e.path)
        .collect()
}

/// 整体替换音色库表（设置页排序/启停/删除后调用），立即应用。
pub fn set_soundfonts(entries: Vec<SoundfontEntry>) {
    if let Ok(mut g) = soundfonts_slot().lock() {
        *g = entries;
    }
    let Some(mut guard) = lock_audio() else {
        return;
    };
    let Some(st) = guard.as_mut() else {
        return;
    };
    apply_soundfonts(st);
}

/// 可加载的音色库路径：裸 SF2，或压缩包整包解压目录下的 SFZ。
///
/// SFZ 的采样是相对路径，单独选一个 `.sfz` 找不到采样，所以只有
/// `soundfonts/` 解压根目录里的 SFZ 才算有效。
pub fn is_soundfont_path(path: &str) -> bool {
    let lower = path.replace('\\', "/").to_ascii_lowercase();
    // SFZ 现在可以从用户目录原地读取（Android 需「所有文件访问」），
    // 不再要求路径里必须出现 /soundfonts/。
    lower.ends_with(".sf2") || lower.ends_with(".sfz")
}

/// 追加一个音色库（已存在则启用并移到最前），立即应用。
pub fn add_soundfont(path: String) {
    if !is_soundfont_path(&path) {
        log::warn!("忽略非音色库文件: {path}");
        return;
    }
    if let Ok(mut g) = soundfonts_slot().lock() {
        match g.iter().position(|e| e.path == path) {
            Some(i) => {
                g[i].enabled = true;
                let e = g.remove(i);
                g.insert(0, e);
            }
            None => g.insert(
                0,
                SoundfontEntry {
                    path: path.clone(),
                    enabled: true,
                },
            ),
        }
    }
    let Some(mut guard) = lock_audio() else {
        return;
    };
    let Some(st) = guard.as_mut() else {
        return;
    };
    apply_soundfonts(st);
    log::info!("音色库已加入: {path}");
}

fn lock_audio() -> Option<std::sync::MutexGuard<'static, Option<AudioState>>> {
    match state_slot().lock() {
        Ok(g) => Some(g),
        Err(e) => Some(e.into_inner()),
    }
}

/// 移动端按黑乐谱工作区语义中性化混音：通道 0 dB 直连 Master、忽略不可用
/// 的插件/路由配置，确保工程能出声。
fn neutral_mixer_params(source: &MixerParams) -> MixerParams {
    engine_mixer_params(source, Profile::BlackMidi)
}

/// 最近一次从当前文档刷新出的混音参数（新引擎创建/重建时下发）。
static MIXER_PARAMS: OnceLock<Mutex<MixerParams>> = OnceLock::new();

fn mixer_params_slot() -> &'static Mutex<MixerParams> {
    MIXER_PARAMS.get_or_init(|| Mutex::new(neutral_mixer_params(&MixerParams::default())))
}

fn cached_mixer_params() -> MixerParams {
    let guard = match mixer_params_slot().lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    guard.clone()
}

/// 从当前文档刷新混音参数缓存并返回。
///
/// 必须在未持有 scene 锁时调用（锁顺序 scene → audio；缓存锁是叶子锁）。
/// 无文档时保留已有缓存。
fn refresh_mixer_params() -> MixerParams {
    let source = scene::scene()
        .lock()
        .ok()
        .and_then(|s| s.document.as_ref().map(|d| d.mixer.clone()));
    let Some(source) = source else {
        return cached_mixer_params();
    };
    let updated = neutral_mixer_params(&source);
    let mut guard = match mixer_params_slot().lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    *guard = updated.clone();
    updated
}

/// 把混音参数同步给当前引擎（内容相同则跳过）。
fn apply_mixer_params(st: &mut AudioState, mixer: MixerParams) {
    if st.mixer_params == mixer {
        return;
    }
    st.mixer_params = mixer.clone();
    st.handle.handle.send(AudioCommand::SetMixerParams {
        params: Box::new(mixer),
    });
}

/// 按给定布局创建音频引擎（首次初始化与文档通道变化共用）。
fn spawn_audio(layout: ChannelLayout, cursor_tick: f64, skip: Vec<bool>) -> Option<AudioState> {
    let cfg = settings();
    // 缓冲默认 2048 帧：AAudio 动态调优在部分机型上收敛慢，固定值更稳
    // （cpal Fixed(n) 实际 capacity 为 2n；蓝牙 A2DP 路径需要更大缓冲）。
    let buffer = if cfg.buffer_size == 0 {
        yinhe_audio::BufferSize::Default
    } else {
        yinhe_audio::BufferSize::Fixed(cfg.buffer_size)
    };
    match yinhe_audio::spawn_cpal_audio(
        48_000,
        layout.clone(),
        buffer,
        None,
        Interpolation::default(),
    ) {
        Ok(handle) => {
            log::info!(
                "音频初始化完成: {} Hz（{} 通道）",
                handle.sample_rate,
                layout.num_channels()
            );
            let mixer_params = cached_mixer_params();
            let mut st = AudioState {
                handle,
                layout,
                mixer_params: mixer_params.clone(),
                cursor_tick,
                sf_sent: None,
                skip,
                smooth_sample: 0,
                smooth_raw: 0,
                smooth_at: None,
                preview_session: None,
                preview_next_session: 0,
            };
            st.handle.handle.send(AudioCommand::SetMixerParams {
                params: Box::new(mixer_params),
            });
            apply_soundfonts(&mut st);
            if !st.skip.is_empty() {
                st.handle.handle.send(AudioCommand::SkipTracks {
                    skip: st.skip.clone(),
                });
            }
            // 应用设置页配置（默认 ignore_velocity=1、max_voices=512：
            // 1024 在 tau 峰值段仍可能超过 512 帧的实时预算）。
            apply_runtime_settings(&st);
            // 新引擎还没收到循环区间；下一帧由 sync_loop 补发。
            if let Ok(mut sent) = loop_sent_slot().lock() {
                *sent = None;
            }
            Some(st)
        }
        Err(e) => {
            log::error!("音频初始化失败（播放不可用）: {e}");
            None
        }
    }
}

/// 通道集合变化（增删通道）时重建引擎：`layout` 定型后不可变，增删通道
/// 都必须用新布局重新 spawn。旧流先同步 pause，再后台线程 drop（join
/// 渲染线程可能数百 ms，不能卡 UI）。
///
/// 返回是否触发了重建；调用方据此决定发 `LoadModel` 还是增量命令。
fn rebuild_for_model(
    slot: &mut Option<AudioState>,
    model: &YinModel,
    cursor_tick: f64,
    skip: Vec<bool>,
) -> bool {
    let needs = match slot.as_ref() {
        Some(st) => !st.layout.matches_model(model),
        None => true,
    };
    if !needs {
        return false;
    }
    if let Some(old) = slot.take() {
        old.handle.pause_stream();
        std::thread::spawn(move || drop(old));
    }
    let layout = ChannelLayout::from_model(model);
    *slot = spawn_audio(layout, cursor_tick, skip);
    true
}

/// 首次使用时初始化音频；返回 false = 初始化失败。
fn ensure_audio() -> bool {
    let Some(mut guard) = lock_audio() else {
        return false;
    };
    if guard.is_some() {
        return true;
    }
    // 没有文档时的兜底布局：16 通道（正常播放/导出都发生在 LoadModel 之后，
    // 那时会按 model 的通道需求重建）。
    let layout = ChannelLayout::from_mask(vec![true; 16]);
    match spawn_audio(layout, 0.0, Vec::new()) {
        Some(st) => {
            *guard = Some(st);
            true
        }
        None => false,
    }
}

/// 检测 cpal 流错误并重建引擎（移动端没有桌面那种设备切换对话框）。
///
/// AAudio 在长时间后台、模拟器音频后端重启、设备路由切换后可能上报
/// `Disconnected`；旧实现只在 `ensure_audio` 里看 `guard.is_some()`，
/// 流死掉后仍一直复用，表现为播放头照走但没有声音。这里检测到
/// `stream_error` 就按当前光标/播放状态重建，和通道变化重建走同一条路径。
///
/// 返回是否执行了重建（没有错误或没有引擎时 false）。
pub fn recover_stream_error() -> bool {
    // 锁顺序 scene → audio：先取模型，再进音频锁。
    let model = current_model();
    let Some(mut guard) = lock_audio() else {
        return false;
    };
    let Some(st) = guard.as_mut() else {
        return false;
    };
    if !st.handle.handle.stream_error() {
        return false;
    }
    let playing = st.handle.handle.is_playing();
    let cursor = if playing {
        match model.as_ref() {
            Some(m) => {
                let seconds = st.smooth_sample_position() as f64 / st.handle.sample_rate as f64;
                seconds_to_tick(m, seconds)
            }
            None => st.cursor_tick,
        }
    } else {
        st.cursor_tick
    };
    let skip = st.skip.clone();
    log::warn!("音频流错误，重建引擎（cursor={cursor:.0}, playing={playing}）");
    if let Some(old) = guard.take() {
        old.handle.pause_stream();
        std::thread::spawn(move || drop(old));
    }
    let Some(model) = model else {
        return true;
    };
    let layout = ChannelLayout::from_model(&model);
    *guard = spawn_audio(layout, cursor, skip);
    resume_rebuilt(&mut guard, model, cursor, playing);
    true
}

fn send_soundfonts(handle: &CpalAudioHandle, layout: &ChannelLayout, paths: &[String]) {
    // 按 layout 激活的源通道下发（最多 256 = 16 port × 16 通道）：
    // 所有通道共用同一份全局音色库表（顺序 = 优先级，靠前者覆盖靠后者）。
    // 具体乐器由 MIDI 的 Program Change 在库内选择。
    let configs: Vec<(u8, Vec<String>)> = (0..layout.num_channels())
        .filter(|&ch| layout.is_active(ch as usize))
        .map(|ch| (ch as u8, paths.to_vec()))
        .collect();
    handle.handle.send(AudioCommand::SetSoundFonts {
        configs: Box::new(configs),
    });
}

/// 把当前启用的音色库表下发给引擎（与上次相同则跳过）。
fn apply_soundfonts(st: &mut AudioState) {
    let paths = enabled_soundfonts();
    if st.sf_sent.as_ref() == Some(&paths) {
        return;
    }
    send_soundfonts(&st.handle, &st.layout, &paths);
    st.sf_sent = Some(paths);
}

/// 轨道 mute/solo 掩码（与桌面 SkipTracks 同机制，超时/丢命令时保留最新值）。
pub fn set_skip_mask(skip: Vec<bool>) {
    let Some(mut guard) = lock_audio() else {
        return;
    };
    let Some(st) = guard.as_mut() else {
        return;
    };
    st.skip = skip.clone();
    st.handle.handle.send(AudioCommand::SkipTracks { skip });
}

/// 音色库切换进度 JSON：`{"loading":bool,"done":n,"total":n,"progress":0..1}`。
pub fn sf_loading_json() -> String {
    let Some(guard) = lock_audio() else {
        return r#"{"loading":false,"done":0,"total":0}"#.into();
    };
    let Some(st) = guard.as_ref() else {
        return r#"{"loading":false,"done":0,"total":0}"#.into();
    };
    let (loading, done, total, progress) = st.handle.handle.sf_progress();
    format!(
        "{{\"loading\":{loading},\"done\":{done},\"total\":{total},\"progress\":{progress:.4}}}"
    )
}

/// 音色库表 JSON（设置页用）：`[{"path":..,"name":..,"enabled":..,"warnings":[..]}, ...]`。
///
/// `warnings` 是该 SFZ 里未支持 opcode 的提示（空数组表示没有或不是 SFZ）。
pub fn soundfonts_json() -> String {
    let items: Vec<serde_json::Value> = soundfonts()
        .into_iter()
        .map(|e| {
            let path = std::path::Path::new(&e.path);
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let warnings: Vec<String> = yinhe_audio::synth::sf_diagnostics::scan(path)
                .into_iter()
                .map(|i| i.message())
                .collect();
            serde_json::json!({
                "path": e.path,
                "name": name,
                "enabled": e.enabled,
                "warnings": warnings,
            })
        })
        .collect();
    serde_json::Value::Array(items).to_string()
}

/// 解析并应用设置页传来的音色库表 JSON（顺序即优先级）。成功 1。
pub fn set_soundfonts_json(json: &str) -> i32 {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return 0;
    };
    let Some(items) = value.as_array() else {
        return 0;
    };
    let entries: Vec<SoundfontEntry> = items
        .iter()
        .filter_map(|it| {
            let path = it.get("path")?.as_str()?.to_string();
            if !is_soundfont_path(&path) {
                log::warn!("忽略非音色库设置项: {path}");
                return None;
            }
            let enabled = it
                .get("enabled")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true);
            Some(SoundfontEntry { path, enabled })
        })
        .collect();
    set_soundfonts(entries);
    1
}

/// 提交一组音符听觉预览（PR 点击/拖动/铅笔）。
///
/// 预览走音频引擎内独立的 PreviewEngine：不占主引擎 voice、不移动播放位置。
/// 力度阈值在这里统一过滤，和真正播放的 `ignore_velocity` 一致。
pub fn preview_notes(notes: Vec<yinhe_audio::PreviewNoteParams>, _exclusive: bool) {
    let threshold = settings().ignore_velocity;
    let notes: Vec<yinhe_audio::PreviewNoteParams> = notes
        .into_iter()
        .filter(|n| n.velocity > threshold)
        .collect();
    if notes.is_empty() {
        stop_preview();
        return;
    }
    if !ensure_audio() {
        return;
    }
    // 不在这里做 recover_stream_error：本函数会被 edit 预览在持有 scene 锁时
    // 调用（preview_note/preview_group），而 recover_stream_error 会先取模型、
    // 二次锁 scene，导致同线程自锁。流失效由 Dart ticker 每秒的
    // yinhe_audio_recover 与 play() 前的检查负责。
    let Some(mut guard) = lock_audio() else {
        return;
    };
    let Some(st) = guard.as_mut() else {
        return;
    };
    let session = match st.preview_session {
        Some(session) => session,
        None => {
            st.preview_next_session = st.preview_next_session.wrapping_add(1).max(1);
            let session = st.preview_next_session;
            st.preview_session = Some(session);
            session
        }
    };
    st.handle
        .handle
        .send(AudioCommand::PreviewNotes { session, notes });
}

/// 停止当前音符预览会话（松手、取消拖拽、双指介入）。
pub fn stop_preview() {
    let Some(mut guard) = lock_audio() else {
        return;
    };
    let Some(st) = guard.as_mut() else {
        return;
    };
    if let Some(session) = st.preview_session.take() {
        st.handle.handle.send(AudioCommand::PreviewEnd { session });
    }
}

/// 音符编辑（移动/增删/改长度）：只重建 audible_notes，不中断播放。
pub fn update_notes(model: Arc<YinModel>) {
    let Some(mut guard) = lock_audio() else {
        return;
    };
    let (cursor, skip, playing) = snapshot_playback(&mut guard, Some(&model));
    if rebuild_for_model(&mut guard, &model, cursor, skip) {
        resume_rebuilt(&mut guard, model, cursor, playing);
        return;
    }
    let Some(st) = guard.as_mut() else {
        return;
    };
    st.handle.handle.send(AudioCommand::UpdateNotes { model });
}

/// 自动化/轨道/撤销重做等结构性编辑：重建 CC + audible_notes，不中断播放。
pub fn reload_notes(model: Arc<YinModel>) {
    // 结构性编辑可能增删轨道/通道与混音节点；先更新混音快照再下发
    // （scene 锁先取后放，再取 AUDIO，不反向嵌套）。
    let mixer = refresh_mixer_params();
    let Some(mut guard) = lock_audio() else {
        return;
    };
    let (cursor, skip, playing) = snapshot_playback(&mut guard, Some(&model));
    if rebuild_for_model(&mut guard, &model, cursor, skip) {
        resume_rebuilt(&mut guard, model, cursor, playing);
        return;
    }
    let Some(st) = guard.as_mut() else {
        return;
    };
    apply_mixer_params(st, mixer);
    st.handle.handle.send(AudioCommand::ReloadNotes { model });
}

/// 文档加载完成：把模型交给音频引擎，并确保音色库已下发。
pub fn on_model_loaded(model: Arc<YinModel>) {
    // 文档替换：刷新混音参数（必须在取 AUDIO 锁前读 scene 文档）。
    let mixer = refresh_mixer_params();
    let Some(mut guard) = lock_audio() else {
        return;
    };
    // 新文档：丢弃旧 skip；通道集合不同（增删 port/通道）时重建引擎，
    // 删除通道也在这里释放对应的音色库引用和渲染缓冲。
    let _ = rebuild_for_model(&mut guard, &model, 0.0, Vec::new());
    let Some(st) = guard.as_mut() else {
        return;
    };
    apply_soundfonts(st);
    apply_mixer_params(st, mixer);
    st.handle.handle.send(AudioCommand::LoadModel { model });
    st.cursor_tick = 0.0;
    log::info!("音频模型已加载（{} 通道）", st.layout.num_channels());
}

/// 重建前快照：当前光标、轨道 skip 掩码、是否正在播放。
///
/// `model` 由调用方提供，避免持 AUDIO 锁时再取 scene 锁（锁顺序 scene → audio）。
fn snapshot_playback(
    guard: &mut Option<AudioState>,
    model: Option<&YinModel>,
) -> (f64, Vec<bool>, bool) {
    match guard.as_mut() {
        Some(st) => {
            let cursor = flow_sync_cursor(st, model);
            (cursor, st.skip.clone(), st.handle.handle.is_playing())
        }
        None => (0.0, Vec::new(), false),
    }
}

/// 通道集合变化后重建引擎：新引擎没有 model，必须 `LoadModel`；之前在
/// 播放则按原 tick 换算 sample 位置继续播放。
fn resume_rebuilt(
    guard: &mut Option<AudioState>,
    model: Arc<YinModel>,
    cursor: f64,
    playing: bool,
) {
    let Some(st) = guard.as_mut() else {
        return;
    };
    let sr = st.handle.sample_rate;
    let from = (model.tempo_map.tick_to_seconds(cursor.max(0.0) as u64) * sr as f64) as u64;
    st.cursor_tick = cursor;
    st.handle.handle.send(AudioCommand::LoadModel { model });
    if playing {
        st.handle
            .handle
            .send(AudioCommand::Play { from_sample: from });
    }
    st.reset_smooth();
}

/// 播放（从暂停位置开始；与暂停点接近时直接 Resume，避免 ring 回退）。
pub fn play() {
    if !ensure_audio() {
        return;
    }
    recover_stream_error();
    // 先取模型快照，再进 AUDIO 锁：避免持 AUDIO 时反向锁 SCENE。
    let model = current_model();
    let mut tick = {
        let Some(mut guard) = lock_audio() else {
            return;
        };
        let Some(st) = guard.as_mut() else {
            return;
        };
        flow_sync_cursor(st, model.as_deref())
    };
    // 上次播放停在工程末尾：再按播放从头开始（常规播放器行为）。
    if let Some(model) = model.as_ref()
        && tick >= model.tick_length as f64
    {
        tick = 0.0;
        if let Some(mut guard) = lock_audio()
            && let Some(st) = guard.as_mut()
        {
            st.cursor_tick = 0.0;
        }
    }
    let seconds = model
        .as_ref()
        .map(|m| m.tempo_map.tick_to_seconds(tick.max(0.0) as u64))
        .unwrap_or(0.0);
    let Some(mut guard) = lock_audio() else {
        return;
    };
    if let Some(st) = guard.as_mut() {
        let from = (seconds * st.handle.sample_rate as f64) as u64;
        // 暂停后引擎位置与光标相差不到 100ms：直接 Resume，保留已排空的
        // ring 尾巴，避免每次继续都回退约 85ms（与桌面端同规则）。
        let engine = st.handle.handle.sample_position();
        let resume = from.abs_diff(engine) < st.handle.sample_rate as u64 / 10;
        if resume {
            st.handle.handle.send(AudioCommand::Resume);
            log::info!("继续: tick={tick:.0} sample={engine}");
        } else {
            st.handle
                .handle
                .send(AudioCommand::Play { from_sample: from });
            log::info!("播放: tick={tick:.0} sample={from}");
        }
        st.reset_smooth();
    }
}

/// 暂停（记录当前光标位置）。返回暂停点 tick；无音频时返回 NaN。
pub fn pause() -> f64 {
    let tick = playback_tick();
    let Some(mut guard) = lock_audio() else {
        return f64::NAN;
    };
    let Some(st) = guard.as_mut() else {
        return f64::NAN;
    };
    st.handle.handle.send(AudioCommand::Pause);
    st.cursor_tick = tick;
    st.reset_smooth();
    log::info!("暂停: tick={tick:.0}");
    tick
}

/// 停止（光标归零）。
pub fn stop() {
    let Some(mut guard) = lock_audio() else {
        return;
    };
    if let Some(st) = guard.as_mut() {
        st.handle.handle.send(AudioCommand::Stop);
        st.cursor_tick = 0.0;
        st.reset_smooth();
        log::info!("停止");
    }
}

pub fn is_playing() -> bool {
    let Some(guard) = lock_audio() else {
        return false;
    };
    guard
        .as_ref()
        .is_some_and(|st| st.handle.handle.is_playing())
}

/// 跳转播放光标（tick）。播放中立即 seek 音频；停止时只移动光标。
pub fn seek(tick: f64) -> bool {
    let tick = tick.max(0.0);
    let seconds = model_seconds(tick);
    let Some(mut guard) = lock_audio() else {
        return false;
    };
    let Some(st) = guard.as_mut() else {
        return false;
    };
    st.cursor_tick = tick;
    if st.handle.handle.is_playing() {
        let sample = (seconds * st.handle.sample_rate as f64) as u64;
        st.handle.handle.send(AudioCommand::Seek { sample });
        st.reset_smooth();
        log::info!("跳转播放位置: tick={tick:.0}");
    }
    true
}

/// 播放到工程末尾：等 release 尾音自然结束后暂停在末尾（不回开头）。
///
/// 返回 `Some(end_tick)` 表示本次调用了暂停，调用方应把 UI 光标设到末尾。
pub fn auto_pause_at_end() -> Option<f64> {
    // 循环开启时播放头会回绕，不能在工程末尾暂停。
    if crate::scene::loop_enabled() {
        return None;
    }
    let model = current_model()?;
    let end_tick = model.tick_length as f64;
    if end_tick <= 0.0 {
        return None;
    }
    let (playing, voices) = {
        let guard = lock_audio()?;
        let st = guard.as_ref()?;
        (
            st.handle.handle.is_playing(),
            st.handle.handle.voice_count(),
        )
    };
    // 还在播、或者 release 尾音还没结束：继续渲染，让最后一个音符自然衰减。
    if !playing || voices > 0 {
        return None;
    }
    if playback_tick() < end_tick {
        return None;
    }
    pause();
    Some(end_tick)
}

/// 当前播放位置（tick）。播放中按采样位置换算，否则返回光标值。
pub fn playback_tick() -> f64 {
    let model = current_model();
    let Some(model) = model else {
        return 0.0;
    };
    playback_tick_for(&model)
}

/// 当前播放位置（tick），模型由调用方提供。
///
/// 供已持有 scene 锁的调用方使用（锁顺序 scene → audio，避免二次加锁死锁）。
pub fn playback_tick_for(model: &YinModel) -> f64 {
    let Some(mut guard) = lock_audio() else {
        return 0.0;
    };
    let Some(st) = guard.as_mut() else {
        return 0.0;
    };
    if st.handle.handle.is_playing() {
        let seconds = st.smooth_sample_position() as f64 / st.handle.sample_rate as f64;
        seconds_to_tick(model, seconds)
    } else {
        st.cursor_tick
    }
}

/// 当前播放位置（秒，供 UI 时间显示）。
pub fn playback_seconds() -> f64 {
    let model = current_model();
    let Some(model) = model else {
        return 0.0;
    };
    let tick = playback_tick();
    model.tempo_map.tick_to_seconds(tick as u64)
}

fn current_model() -> Option<Arc<YinModel>> {
    scene::scene().lock().ok().and_then(|s| s.model.clone())
}

fn model_seconds(tick: f64) -> f64 {
    current_model()
        .map(|m| m.tempo_map.tick_to_seconds(tick.max(0.0) as u64))
        .unwrap_or(0.0)
}

/// 播放中：用采样位置刷新光标；返回最新光标 tick。
///
/// `model` 由调用方传入。禁止在这里调用 `current_model()`：本函数在 AUDIO
/// 锁内执行，再去拿 SCENE 会与 `view_snapshot`（SCENE → AUDIO）形成 ABBA。
fn flow_sync_cursor(st: &mut AudioState, model: Option<&YinModel>) -> f64 {
    if st.handle.handle.is_playing()
        && let Some(model) = model
    {
        let seconds = st.smooth_sample_position() as f64 / st.handle.sample_rate as f64;
        st.cursor_tick = seconds_to_tick(model, seconds);
    }
    st.cursor_tick
}

/// 秒数 → tick（`tick_to_seconds` 单调递增，二分 40 次）。
///
/// 上限用 `u32::MAX`（与桌面端一致）：光标超过末尾时不会被截断。
fn seconds_to_tick(model: &YinModel, seconds: f64) -> f64 {
    let (mut lo, mut hi) = (0.0f64, u32::MAX as f64);
    for _ in 0..40 {
        let mid = (lo + hi) * 0.5;
        if model.tempo_map.tick_to_seconds(mid as u64) < seconds {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let tick = hi.round();
    // 0 BPM 剪切段内 tick_to_seconds 是常量：二分会落在剪切起点，
    // 这里直接推进到区间末端（跳转目标），否则播放头会停在剪切起点。
    for &(start, end) in &model.tempo_map.skip_ranges {
        if tick >= start as f64 && tick < end as f64 {
            return end as f64;
        }
    }
    tick
}

#[cfg(test)]
mod tests {
    use super::{is_soundfont_path, neutral_mixer_params};
    use yinhe_editor_core::{Document, Profile, engine_mixer_params};
    use yinhe_types::ChannelId;

    #[test]
    fn soundfont_path_extensions() {
        assert!(is_soundfont_path("/files/Studio.SF2"));
        assert!(is_soundfont_path("/files/soundfonts/pack/tone.sfz"));
        assert!(is_soundfont_path("/storage/emulated/0/Music/tone.sfz"));
        assert!(!is_soundfont_path("/files/song.mid"));
        assert!(!is_soundfont_path("/files/bare.sf2x"));
        assert!(!is_soundfont_path("/files/font.sf3"));
        assert!(!is_soundfont_path("/files/no_ext"));
    }

    /// 回归：混音图只通过 Master send 出声。移动端漏发 SetMixerParams 时
    /// 所有通道都没有 Master send，输出恒为 0（播放无声）。
    #[test]
    fn neutral_mixer_routes_every_project_node_to_master() {
        let doc = Document::empty_new_project();
        let params = engine_mixer_params(&doc.mixer, Profile::BlackMidi);
        assert!(!params.nodes.is_empty(), "新工程应有轨道 LC 节点");
        for node in &params.nodes {
            assert!(
                params.channel_sends.iter().any(|s| s.source == node.id
                    && s.target == ChannelId::Master
                    && s.amount > 0.0),
                "节点 {:?} 缺少到 Master 的发送",
                node.id
            );
        }
        assert_eq!(params.master.strip.gain, 1.0);
    }

    /// 移动端没有混音台 UI：DAW 工程里的静音/推子/路由不能把手机端锁成无声。
    #[test]
    fn neutral_mixer_overrides_unavailable_daw_routing() {
        let doc = Document::empty_new_project();
        let mut raw = doc.mixer.clone();
        for node in &mut raw.nodes {
            node.strip.gain = 0.0;
            node.strip.mute = true;
            node.output = Some(ChannelId::Master);
        }
        raw.channel_sends.clear();

        let params = neutral_mixer_params(&raw);
        assert!(!params.nodes.is_empty());
        for node in &params.nodes {
            assert_eq!(node.strip.gain, 1.0, "节点 {:?} gain 应恢复 1.0", node.id);
            assert!(!node.strip.mute, "节点 {:?} 不应静音", node.id);
            assert!(node.output.is_none());
            assert!(
                params.channel_sends.iter().any(|s| s.source == node.id
                    && s.target == ChannelId::Master
                    && s.amount == 1.0)
            );
        }
    }
}
