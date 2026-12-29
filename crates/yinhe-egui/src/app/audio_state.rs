//! Audio subsystem state — fields related to the audio engine and playback.

use std::time::Instant;

use yinhe_audio::channel_layout::ChannelLayout;
use yinhe_types::Interpolation;

/// 影响音频引擎 spawn 的设置字段快照。
///
/// 三处使用：
/// - 设置对话框关闭：当前设置与引擎创建快照不一致 → teardown 重建；
/// - 引擎复用：`AudioState::engine_key` 记录引擎创建时的输入，跨文档复用前
///   要求其与当前设置一致；
/// - spawn 在飞期间设置变化：结果快照与当前设置比对，不一致丢弃重来。
///
/// 覆盖 `spawn_cpal_audio` 的全部设置输入：采样率、缓冲大小、输出设备、插值。
/// **不含全局音色库**——音色库可在活引擎上在线替换
/// （`SetSoundFonts`），改库不需要重建引擎。`key_voice_limit` / `max_voices` /
/// `ignore_velocity` 由命令在线应用，不参与。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct EngineSpawnKey {
    sample_rate: u32,
    buffer_size: u32,
    output_device_name: Option<String>,
    interpolation: Interpolation,
}

impl EngineSpawnKey {
    pub(crate) fn of(settings: &crate::audio_settings::AudioSettings) -> Self {
        Self {
            sample_rate: settings.sample_rate,
            buffer_size: settings.buffer_size,
            output_device_name: settings.output_device_name.clone(),
            interpolation: settings.interpolation,
        }
    }
}

/// 加载完成但等音频就绪（`audio_ready`）后才激活显示的文档。
pub(crate) struct PendingDocActivate {
    /// 文档在 `workspace.documents` 中的索引。
    pub idx: usize,
    /// 是否替换初始 Untitled（激活时删除 index 0）。
    pub replace_untitled: bool,
    /// "加载完成"toast 的文件名（激活时才弹）。
    pub file_name: String,
    /// 完成卡 detail（加载耗时）。
    pub detail: Option<String>,
}

/// 后台 teardown 回传的处理器批次（inserts + instruments）+ 归属文档索引。
type TeardownReturnBatch = (
    std::sync::mpsc::Receiver<(
        Vec<Box<dyn yinhe_mixer::InsertProcessor>>,
        Vec<(u64, Box<dyn yinhe_mixer::InstrumentProcessor>)>,
    )>,
    usize,
);

/// 欠载实时状态机结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnderrunStatus {
    None,
    Alert,
    Recovered,
}

/// All audio-engine-related state, extracted from `App` to reduce the God Object.
pub(crate) struct AudioState {
    /// The active audio backend handle (None if not initialized yet).
    pub handle: Option<yinhe_audio::CpalAudioHandle>,
    /// Which document index the audio engine is currently bound to.
    /// Used to detect document switches that require an audio rebuild.
    pub active_doc: Option<usize>,
    /// 引擎创建时的设置快照（`EngineSpawnKey::of`）。`None` = 无引擎。
    /// 文档切换时若与当前设置一致、且布局/音色库被覆盖，可复用引擎不重建。
    pub engine_key: Option<EngineSpawnKey>,
    /// 引擎创建时发送的音色库配置（源通道 → paths）。
    /// 文档复用时要求新文档需要的配置逐通道完全相同（避免重复加载/替换）。
    pub engine_sf_configs: Vec<(u8, Vec<String>)>,
    /// 当前引擎创建时使用的 `ChannelLayout` 快照。
    ///
    /// 用于在 `notify_notes_changed` / `notify_audio_model_changed` 里检测
    /// channel 激活状态是否翻转：若 `layout.covers_model(model)` 为 false，
    /// 说明 model 用到了引擎未激活的通道，必须 teardown + 重建引擎。
    /// 覆盖成立（含"占用减少"）则走便宜的 `UpdateNotes` / `ReloadNotes` 路径。
    ///
    /// `None` 表示引擎尚未 spawn，下一帧 `rebuild_audio_if_needed` 会用新 model
    /// 重新算 layout 并填入此字段。
    pub last_channel_layout: Option<ChannelLayout>,
    /// 播放头连续时钟估计：音频消费位置作相位基准，帧间用单调墙钟平滑外推。
    pub playback_clock: Option<crate::app::playback_clock::PlaybackClock>,
    /// 上一帧插值写入的播放头 tick。用户播放中点击标尺/输入时间码改
    /// `cursor_tick` 时据此检测，并向引擎发 Seek（否则下一帧就被覆盖）。
    pub last_playback_tick: Option<f64>,
    /// 本次播放的起点 tick（开始播放时的光标位置）。「暂停回到起点」开关用：
    /// 开关开启时暂停后光标跳回这里。停止播放时清空。
    pub play_start_tick: Option<f64>,
    /// 待落地的「暂停回到起点」位置：Pause 发出后等引擎确认停下再写光标
    /// （音频线程下一次回调才把 is_playing 置假，这期间插值会覆盖光标）。
    pub pending_return_tick: Option<f64>,
    /// 最近一次推给音频引擎的 loop 状态 `(enabled, start_tick, end_tick)`。
    /// 每帧与当前文档比较，变化才发 `SetLoop`（拖拽时也只发变化帧）。
    pub loop_sent: Option<(bool, u32, u32)>,
    /// 播放自然到达结尾（最后一个事件之后）：UI 已置为停止态，但引擎可能还在
    /// 播放 release 尾音。下次按播放应直接从头开始，而不是先当成暂停。
    pub natural_end: bool,
    /// Set when Play/Resume is sent but the audio thread hasn't acknowledged yet.
    /// Ensures request_repaint() keeps firing until is_playing() returns true.
    pub pending_playback: bool,
    /// 用户暂停后停留的暂停态（直到继续播放、停止或重建引擎）。
    pub paused: bool,
    /// 播放自然到达末尾后的结束态（直到再次播放或停止）。
    pub ended: bool,
    /// 上一次读取的音频欠载累计样本数（用于检测新增欠载）。
    pub last_underrun_total: u64,
    /// 最近一次播放中发生欠载的时刻；持续 2 秒无新增欠载后转为恢复提示。
    pub underrun_alert_at: Option<std::time::Instant>,
    /// 欠载恢复提示的起始时刻（显示 2 秒后回到播放状态）。
    pub underrun_recovered_at: Option<std::time::Instant>,
    /// 上一次读取到的分原因限声累计计数（每键淘汰 / 全局淘汰 / 提前过滤起音）。
    pub last_evicted_per_key: u64,
    pub last_evicted_global: u64,
    pub last_rejected_onsets: u64,
    /// 本帧音频实时诊断快照：由每帧 poll 更新，标题栏只读取不推进状态机。
    pub live_underrun: UnderrunStatus,
    pub live_voice_limited: bool,
    pub live_master_overload: bool,
    /// 诊断：Play/Resume 发出时刻（音频确认播放时打印等待时长）。
    pub pending_playback_since: Option<std::time::Instant>,
    /// teardown 后台线程回收的 insert / instrument 处理器（渲染线程 join
    /// 完成后回传）与归属文档索引。`poll_teardown_returns` 每帧尝试收取。
    pub pending_teardown_returns: Option<TeardownReturnBatch>,
    /// 待激活的文档（音频就绪后由 `poll_pending_doc_activate` 激活显示）。
    pub pending_doc_activate: Option<PendingDocActivate>,
    /// 设备切换对话框是否需要显示。
    ///
    /// 两种触发场景：
    /// - cpal `stream_error` 置位（设备热拔/驱动崩溃，流已死，必须切换）
    /// - 设备列表变更（插拔耳机，流还活着，可选切换）
    ///
    /// 用户选了新设备且 spawn 成功后置回 false；spawn 失败则保持 true，
    /// 对话框继续显示错误让用户重选。**spawn 失败但不来自对话框**（首次
    /// 重建/跟随默认设备重连）不置这个字段，只发标题栏常驻通知。
    pub device_switch_pending: bool,
    /// true = 流已死（stream_error），必须切换或退出，对话框不显示"保持当前设备"按钮。
    /// false = 设备列表变更（插拔耳机），流还活着，对话框显示"保持当前设备"按钮。
    pub device_switch_required: bool,
    /// 上一次设备切换 spawn 失败的错误信息（设备切换对话框底部红字）。
    /// spawn 失败的常驻通知另走 `toast.audio_switch_failed`，不复用这条文案。
    pub device_switch_error: Option<String>,
    /// 上一次轮询到的系统输出设备列表，用于检测设备插拔。
    /// 空 Vec 表示还没初始化过（首次轮询只记录、不触发对话框）。
    pub last_known_devices: Vec<String>,
    /// 音色库加载进度状态：期望加载的 port 总数（完成计数基准）与等待标志。
    /// `sf_pending = true` 时每帧 `poll_audio_progress` 轮询实际完成数。
    pub sf_total: usize,
    pub sf_pending: bool,
    /// `sf_loaded` 计数基准：引擎生命周期内音色库会多次在线替换，进度应看
    /// "本轮起点之后的完成数"（`sf_loaded_count - sf_loaded_base`）。
    pub sf_loaded_base: usize,
    /// 引擎当前已应用的力度忽略阈值（`SetIgnoreVelocity` 发送后更新）。
    /// `None` = 引擎未就绪。阈值现在是 dispatch 期实时判断，仍做去重：
    /// 避免每次关闭设置都白发一条命令。
    pub applied_ignore_velocity: Option<u8>,
    /// 引擎重建/切换的等待 toast 起始时刻（`Some` = 进行中）。
    /// `rebuild_audio_if_needed` 建卡时置位，音频就绪/失败时收尾清空。
    pub engine_toast: Option<std::time::Instant>,
    /// 上一次轮询设备列表的时间。每秒轮询一次，避免每帧调用 cpal 枚举。
    pub last_device_poll: Option<std::time::Instant>,
    /// spawn_cpal_audio 失败的错误信息。Some 表示失败，rebuild_audio_if_needed
    /// 不再重试，直到用户切换设备/文档/设置清除它。
    pub spawn_error: Option<String>,
    /// `spawn_error` 归属的文档，`Some(idx)` 时仅该文档不重试，切到其他文档可重活。
    pub spawn_error_doc: Option<usize>,
    /// 后台 spawn 状态：spawn 是为哪个 doc 发起的（完成时对比 active_doc，
    /// 不一致则丢弃结果）与结果通道。Some = spawn 进行中。
    pub spawn_for_doc: Option<usize>,
    /// spawn 结果携带**发起时的设置快照**：完成时与当前设置比对，不一致
    /// （在飞期间用户改了插值/采样率/后端等）则丢弃重来，避免旧设置引擎被
    /// 安装并被误记为最新（导致新设置永不生效）。
    pub spawn_rx: Option<
        std::sync::mpsc::Receiver<Result<(yinhe_audio::CpalAudioHandle, EngineSpawnKey), String>>,
    >,
    /// 设备切换时保存的播放位置（秒，而非 sample）：新设备协商出的采样率
    /// 可能不同，用 sample 下标恢复会让位置按比例漂移。
    pub spawn_restore_secs: Option<f64>,
    /// spawn 期间暂存的 layout 快照（flip 检测用），完成后写入 last_channel_layout。
    pub pending_layout: Option<ChannelLayout>,
}

impl AudioState {
    pub fn new() -> Self {
        Self {
            handle: None,
            active_doc: None,
            engine_key: None,
            engine_sf_configs: Vec::new(),
            last_channel_layout: None,
            playback_clock: None,
            last_playback_tick: None,
            play_start_tick: None,
            pending_return_tick: None,
            loop_sent: None,
            natural_end: false,
            pending_playback: false,
            paused: false,
            ended: false,
            last_underrun_total: 0,
            underrun_alert_at: None,
            underrun_recovered_at: None,
            last_evicted_per_key: 0,
            last_evicted_global: 0,
            last_rejected_onsets: 0,
            live_underrun: UnderrunStatus::None,
            live_voice_limited: false,
            live_master_overload: false,
            pending_playback_since: None,
            pending_teardown_returns: None,
            pending_doc_activate: None,
            device_switch_pending: false,
            device_switch_required: false,
            device_switch_error: None,
            last_known_devices: Vec::new(),
            sf_total: 0,
            sf_pending: false,
            sf_loaded_base: 0,
            applied_ignore_velocity: None,
            engine_toast: None,
            last_device_poll: None,
            spawn_error: None,
            spawn_error_doc: None,
            spawn_for_doc: None,
            spawn_rx: None,
            spawn_restore_secs: None,
            pending_layout: None,
        }
    }
}

impl AudioState {
    /// 清理欠载/恢复提示，但不改计数基线（暂停、停止、自然结束时调用）。
    pub(crate) fn clear_underrun_alerts(&mut self) {
        self.underrun_alert_at = None;
        self.underrun_recovered_at = None;
    }

    /// 引擎销毁/重建时彻底清理欠载状态，避免旧提示覆盖新引擎。
    pub(crate) fn reset_underrun_state(&mut self) {
        self.last_underrun_total = 0;
        self.last_evicted_per_key = 0;
        self.last_evicted_global = 0;
        self.last_rejected_onsets = 0;
        self.live_underrun = UnderrunStatus::None;
        self.live_voice_limited = false;
        self.live_master_overload = false;
        self.clear_underrun_alerts();
    }

    /// 新一轮播放/切换文档时丢弃旧提示并以当前累计值为基线：
    /// 旧累计只作为历史记录，之后新增的欠载/限声才告警。
    pub(crate) fn rebase_underrun(
        &mut self,
        total: u64,
        diagnostics: yinhe_audio::VoiceDiagnostics,
    ) {
        self.last_underrun_total = total;
        self.last_evicted_per_key = diagnostics.evicted_per_key;
        self.last_evicted_global = diagnostics.evicted_global;
        self.last_rejected_onsets = diagnostics.rejected_onsets;
        self.clear_underrun_alerts();
    }

    /// 推进欠载状态机：只在播放中且无设备错误时检测新增欠载；
    /// 停止/暂停立即清空提示，不产生“已恢复”；持续正常输出 2 秒后才报恢复。
    pub(crate) fn refresh_underrun(
        &mut self,
        now: Instant,
        total: Option<u64>,
        engine_playing: bool,
        stream_error: bool,
        handle_present: bool,
    ) -> UnderrunStatus {
        let healthy = handle_present && !stream_error && engine_playing;
        if let Some(total) = total {
            if total < self.last_underrun_total {
                self.last_underrun_total = total;
            }
            if total > self.last_underrun_total {
                if healthy {
                    self.underrun_alert_at = Some(now);
                    self.underrun_recovered_at = None;
                }
                self.last_underrun_total = total;
            }
        } else {
            self.last_underrun_total = 0;
        }
        if !healthy {
            self.clear_underrun_alerts();
            return UnderrunStatus::None;
        }
        if let Some(at) = self.underrun_alert_at {
            if now.duration_since(at) >= std::time::Duration::from_secs(2) {
                self.underrun_alert_at = None;
                self.underrun_recovered_at = Some(now);
                return UnderrunStatus::Recovered;
            }
            self.underrun_recovered_at = None;
            return UnderrunStatus::Alert;
        }
        if let Some(at) = self.underrun_recovered_at {
            if now.duration_since(at) >= std::time::Duration::from_secs(2) {
                self.underrun_recovered_at = None;
                return UnderrunStatus::None;
            }
            return UnderrunStatus::Recovered;
        }
        UnderrunStatus::None
    }

    /// 读取分原因限声诊断；健康播放中任一计数器新增就返回 true。
    /// 每键淘汰 / 全局淘汰 / 提前过滤起音分别更新基线，计数器回退（引擎重建）
    /// 只重置该基线，不误报限声。不根据 CPU 占用或复音数猜测限声。
    pub(crate) fn observe_voice_evictions(
        &mut self,
        diagnostics: Option<yinhe_audio::VoiceDiagnostics>,
        healthy: bool,
    ) -> bool {
        let Some(d) = diagnostics else {
            self.last_evicted_per_key = 0;
            self.last_evicted_global = 0;
            self.last_rejected_onsets = 0;
            return false;
        };
        let mut increased = false;
        if d.evicted_per_key < self.last_evicted_per_key {
            self.last_evicted_per_key = d.evicted_per_key;
        } else {
            increased |= d.evicted_per_key > self.last_evicted_per_key;
            self.last_evicted_per_key = d.evicted_per_key;
        }
        if d.evicted_global < self.last_evicted_global {
            self.last_evicted_global = d.evicted_global;
        } else {
            increased |= d.evicted_global > self.last_evicted_global;
            self.last_evicted_global = d.evicted_global;
        }
        if d.rejected_onsets < self.last_rejected_onsets {
            self.last_rejected_onsets = d.rejected_onsets;
        } else {
            increased |= d.rejected_onsets > self.last_rejected_onsets;
            self.last_rejected_onsets = d.rejected_onsets;
        }
        healthy && increased
    }

    /// 引擎创建快照与当前设置不一致（需要 teardown 重建，调用方先确认引擎存在）。
    ///
    /// 判断用「引擎创建时的快照 vs 当前设置」，不能用「帧间 diff」：
    /// 设置在设置窗口打开期间就已改好，关闭帧的 prev 已是新值，diff 恒等。
    pub(crate) fn engine_spawn_key_stale(
        &self,
        settings: &crate::audio_settings::AudioSettings,
    ) -> bool {
        self.engine_key.as_ref() != Some(&EngineSpawnKey::of(settings))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_settings::AudioSettings;

    /// 回归：EngineSpawnKey 必须覆盖 spawn 的全部设置输入——任一输入变化都要
    /// 让 key 不同。`interpolation` 曾漏出 key：改插值后关闭设置不重建、
    /// 设置永不生效（用户报告「关闭设置无法重置音频流」的确定性原因）。
    #[test]
    fn engine_spawn_key_covers_spawn_inputs() {
        let mk = AudioSettings::default;
        let k0 = EngineSpawnKey::of(&mk());

        let mut s = mk();
        s.sample_rate = s.sample_rate.wrapping_add(1);
        assert_ne!(
            EngineSpawnKey::of(&s),
            k0,
            "sample_rate 必须纳入 EngineSpawnKey"
        );

        let mut s = mk();
        s.buffer_size = s.buffer_size.wrapping_add(1);
        assert_ne!(
            EngineSpawnKey::of(&s),
            k0,
            "buffer_size 必须纳入 EngineSpawnKey"
        );

        let mut s = mk();
        s.output_device_name = Some("__none__".into());
        assert_ne!(
            EngineSpawnKey::of(&s),
            k0,
            "output_device_name 必须纳入 EngineSpawnKey"
        );

        let mut s = mk();
        s.interpolation = match s.interpolation {
            Interpolation::Nearest => Interpolation::Linear,
            Interpolation::Linear => Interpolation::Cubic,
            Interpolation::Cubic => Interpolation::Nearest,
        };
        assert_ne!(
            EngineSpawnKey::of(&s),
            k0,
            "interpolation 必须纳入 EngineSpawnKey"
        );

        // 全局音色库**不**纳入 EngineSpawnKey：改库走活引擎在线替换
        // （`SetSoundFonts`），不应触发 teardown + 重开 cpal 流。
        let mut s = mk();
        s.global_sf_config.entries.push(Default::default());
        assert_eq!(
            EngineSpawnKey::of(&s),
            k0,
            "global_sf_config 不应纳入 EngineSpawnKey（在线替换）"
        );
    }

    /// 回归：设置窗口关闭时的重建判定必须对比「引擎创建快照 vs 当前设置」。
    /// 曾经用「关闭帧的帧间 diff」判定——设置值在窗口打开期间就改好了，
    /// 关闭帧 diff 恒等 → 永远不重建，表现为"改设置必须重启 App"。
    #[test]
    fn stale_spawn_key_is_detected_after_settings_change() {
        let settings = AudioSettings::default();
        let mut state = AudioState::new();
        state.engine_key = Some(EngineSpawnKey::of(&settings));
        assert!(
            !state.engine_spawn_key_stale(&settings),
            "设置未变：引擎快照不 stale"
        );

        let mut changed = settings.clone();
        changed.interpolation = match changed.interpolation {
            Interpolation::Nearest => Interpolation::Linear,
            _ => Interpolation::Nearest,
        };
        assert!(
            state.engine_spawn_key_stale(&changed),
            "设置已变：引擎快照 stale（关闭设置时必须重建）"
        );

        state.engine_key = None;
        assert!(
            state.engine_spawn_key_stale(&settings),
            "无引擎快照视为 stale（由调用方结合 handle 存在性判断）"
        );
    }
    #[test]
    fn underrun_pause_does_not_report_recovery() {
        let mut state = AudioState::new();
        let t0 = Instant::now();
        assert_eq!(
            state.refresh_underrun(t0, Some(10), true, false, true),
            UnderrunStatus::Alert
        );
        // 暂停后引擎不再 playing：立即清空，两秒后也不得报恢复。
        assert_eq!(
            state.refresh_underrun(
                t0 + std::time::Duration::from_millis(500),
                Some(10),
                false,
                false,
                true
            ),
            UnderrunStatus::None
        );
        assert_eq!(
            state.refresh_underrun(
                t0 + std::time::Duration::from_secs(3),
                Some(10),
                false,
                false,
                true
            ),
            UnderrunStatus::None
        );
        assert!(state.underrun_recovered_at.is_none());
    }

    #[test]
    fn underrun_stream_error_clears_alert_and_never_reports_recovery() {
        let mut state = AudioState::new();
        let t0 = Instant::now();
        assert_eq!(
            state.refresh_underrun(t0, Some(5), true, false, true),
            UnderrunStatus::Alert
        );
        assert_eq!(
            state.refresh_underrun(
                t0 + std::time::Duration::from_secs(1),
                Some(5),
                true,
                true,
                true
            ),
            UnderrunStatus::None
        );
        assert!(state.underrun_alert_at.is_none());
        assert!(state.underrun_recovered_at.is_none());
    }

    #[test]
    fn underrun_recovery_requires_continuous_playing_output() {
        let mut state = AudioState::new();
        let t0 = Instant::now();
        assert_eq!(
            state.refresh_underrun(t0, Some(5), true, false, true),
            UnderrunStatus::Alert
        );
        assert_eq!(
            state.refresh_underrun(
                t0 + std::time::Duration::from_secs(1),
                Some(5),
                true,
                false,
                true
            ),
            UnderrunStatus::Alert
        );
        assert_eq!(
            state.refresh_underrun(
                t0 + std::time::Duration::from_millis(2500),
                Some(5),
                true,
                false,
                true
            ),
            UnderrunStatus::Recovered
        );
        assert_eq!(
            state.refresh_underrun(
                t0 + std::time::Duration::from_secs(5),
                Some(5),
                true,
                false,
                true
            ),
            UnderrunStatus::None
        );
    }

    #[test]
    fn engine_rebuild_clears_old_underrun_and_uses_new_baseline() {
        let mut state = AudioState::new();
        let t0 = Instant::now();
        state.refresh_underrun(t0, Some(50), true, false, true);
        assert!(state.underrun_alert_at.is_some());
        state.reset_underrun_state();
        assert!(state.underrun_alert_at.is_none());
        assert_eq!(state.last_underrun_total, 0);
        // 新引擎从 0 开始累计：第一次出现新增欠载即可告警。
        assert_eq!(
            state.refresh_underrun(
                t0 + std::time::Duration::from_secs(3),
                Some(2),
                true,
                false,
                true
            ),
            UnderrunStatus::Alert
        );
    }

    #[test]
    fn playback_restart_resets_baseline() {
        let mut state = AudioState::new();
        let t0 = Instant::now();
        state.refresh_underrun(t0, Some(40), true, false, true);
        state.last_underrun_total = 40;
        state.clear_underrun_alerts();
        assert!(state.underrun_alert_at.is_none());
        assert_eq!(state.last_underrun_total, 40);
        // 旧累计不重复触发；从新基线之后的新增才告警。
        assert_eq!(
            state.refresh_underrun(
                t0 + std::time::Duration::from_secs(1),
                Some(40),
                true,
                false,
                true
            ),
            UnderrunStatus::None
        );
        assert_eq!(
            state.refresh_underrun(
                t0 + std::time::Duration::from_secs(2),
                Some(41),
                true,
                false,
                true
            ),
            UnderrunStatus::Alert
        );
    }
    #[test]
    fn stopped_output_clears_underrun_without_reporting_recovery() {
        let mut state = AudioState::new();
        let t0 = Instant::now();
        assert_eq!(
            state.refresh_underrun(t0, Some(8), true, false, true),
            UnderrunStatus::Alert
        );
        // 输出停止（引擎不再播放）：立刻清空，不得进入恢复提示。
        assert_eq!(
            state.refresh_underrun(
                t0 + std::time::Duration::from_secs(3),
                Some(8),
                false,
                false,
                true
            ),
            UnderrunStatus::None
        );
        assert!(state.underrun_recovered_at.is_none());
    }

    #[test]
    fn device_fault_overrides_existing_recovery_state() {
        let mut state = AudioState::new();
        let t0 = Instant::now();
        assert_eq!(
            state.refresh_underrun(t0, Some(3), true, false, true),
            UnderrunStatus::Alert
        );
        assert_eq!(
            state.refresh_underrun(
                t0 + std::time::Duration::from_secs(3),
                Some(3),
                true,
                false,
                true
            ),
            UnderrunStatus::Recovered
        );
        // 恢复提示存续期间设备故障：立即清空，不得继续报“已恢复”。
        assert_eq!(
            state.refresh_underrun(
                t0 + std::time::Duration::from_secs(3),
                Some(3),
                true,
                true,
                true
            ),
            UnderrunStatus::None
        );
        assert!(state.underrun_alert_at.is_none());
        assert!(state.underrun_recovered_at.is_none());
    }

    #[test]
    fn document_switch_rebases_underrun_history() {
        let mut state = AudioState::new();
        let t0 = Instant::now();
        state.refresh_underrun(t0, Some(70), true, false, true);
        state.rebase_underrun(70, yinhe_audio::VoiceDiagnostics::default());
        assert!(state.underrun_alert_at.is_none());
        assert!(state.underrun_recovered_at.is_none());
        // 切换文档后的旧累计不触发告警/恢复。
        assert_eq!(
            state.refresh_underrun(
                t0 + std::time::Duration::from_secs(3),
                Some(70),
                false,
                false,
                true
            ),
            UnderrunStatus::None
        );
        // 新文档中真正新增的欠载才告警。
        assert_eq!(
            state.refresh_underrun(
                t0 + std::time::Duration::from_secs(4),
                Some(72),
                true,
                false,
                true
            ),
            UnderrunStatus::Alert
        );
    }

    fn diagnostics_with(per_key: u64, global: u64, rejected: u64) -> yinhe_audio::VoiceDiagnostics {
        yinhe_audio::VoiceDiagnostics {
            evicted_per_key: per_key,
            evicted_global: global,
            rejected_onsets: rejected,
            ..Default::default()
        }
    }

    #[test]
    fn rebase_and_reset_clear_voice_eviction_baselines() {
        let mut state = AudioState::new();
        state.last_evicted_per_key = 5;
        state.last_evicted_global = 6;
        state.last_rejected_onsets = 7;
        state.rebase_underrun(10, diagnostics_with(12, 13, 14));
        assert_eq!(state.last_underrun_total, 10);
        assert_eq!(state.last_evicted_per_key, 12);
        assert_eq!(state.last_evicted_global, 13);
        assert_eq!(state.last_rejected_onsets, 14);
        assert!(state.underrun_alert_at.is_none());
        state.reset_underrun_state();
        assert_eq!(state.last_evicted_per_key, 0);
        assert_eq!(state.last_evicted_global, 0);
        assert_eq!(state.last_rejected_onsets, 0);
    }

    #[test]
    fn voice_limit_alert_separates_eviction_and_rejected_onsets() {
        let mut state = AudioState::new();
        // 复音数增长但没有淘汰/过滤事件：不得报限声。
        assert!(!state.observe_voice_evictions(Some(diagnostics_with(0, 0, 0)), true));
        assert!(!state.observe_voice_evictions(Some(diagnostics_with(0, 0, 0)), true));
        // 每键淘汰增加：告警，且不污染全局基线。
        assert!(state.observe_voice_evictions(Some(diagnostics_with(2, 0, 0)), true));
        assert_eq!(state.last_evicted_per_key, 2);
        assert_eq!(state.last_evicted_global, 0);
        // 全局淘汰增加：告警。
        assert!(state.observe_voice_evictions(Some(diagnostics_with(2, 3, 0)), true));
        // 起音过滤增加：同样告警（这是过载起音的独立原因）。
        assert!(state.observe_voice_evictions(Some(diagnostics_with(2, 3, 4)), true));
        // 没有新增：下一帧回到正常状态。
        assert!(!state.observe_voice_evictions(Some(diagnostics_with(2, 3, 4)), true));
        // 不健康（暂停/设备故障）时计数变化只更新基线，不告警。
        assert!(!state.observe_voice_evictions(Some(diagnostics_with(5, 6, 7)), false));
        assert_eq!(state.last_evicted_per_key, 5);
        assert_eq!(state.last_evicted_global, 6);
        assert_eq!(state.last_rejected_onsets, 7);
        assert!(!state.observe_voice_evictions(None, true));
        assert_eq!(state.last_evicted_per_key, 0);
        assert_eq!(state.last_evicted_global, 0);
        assert_eq!(state.last_rejected_onsets, 0);
    }
}
