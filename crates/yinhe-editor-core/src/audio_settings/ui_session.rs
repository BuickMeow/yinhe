//! 运行时 UI 会话态：设置窗口/快捷键录制/设备枚举等交互过程状态。
//!
//! 这些字段**不落盘**（挂在 [`super::AudioSettings::ui_session`] 上并整体
//! `#[serde(skip)]`），与配置本身的职责分离：配置只保留用户可持久化的选择。

/// 软音源运行状态（UI 只读快照，由应用层每帧从 `SoftSynthService` 同步）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SoftSynthStatusState {
    #[default]
    Stopped,
    Starting,
    Running,
    Error,
}

/// 软音源诊断视图（避免 UI/设置结构反向依赖 yinhe-audio 类型）。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SoftSynthStatusView {
    pub state: SoftSynthStatusState,
    pub error: Option<String>,
    pub sample_rate: u32,
    pub active_voices: usize,
    pub fading_voices: usize,
    pub effective_voice_budget: usize,
    pub queue_capacity: usize,
    pub queue_occupancy: usize,
    pub queue_peak: usize,
    pub dropped_total: u64,
    pub overflow_count: u64,
    pub panic_count: u64,
    pub received_events: u64,
    pub late_events: u64,
    pub late_max_frames: u64,
    pub output_peak: f32,
    pub output_peak_max: f32,
    pub underrun_frames: u64,
    pub underrun_callbacks: u64,
    pub output_muted_blocks: u64,
    pub output_non_finite_samples: u64,
    pub output_abnormal_samples: u64,
}

/// 面板自定义窗口的来源/目标容器。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum PanelContainer {
    Left,
    #[default]
    Right,
    Hud,
}

/// 打开自定义面板窗口时的三容器布局快照（取消/Esc/遮罩完整恢复）。
#[derive(Clone, Debug, PartialEq)]
pub struct PanelLayoutSnapshot {
    pub left: crate::right_panel_layout::RightPanelLayout,
    pub right: crate::right_panel_layout::RightPanelLayout,
    pub hud: crate::right_panel_layout::RightPanelLayout,
}

/// 设置窗口与设备枚举的临时状态，随进程生命周期存活。
#[derive(Debug, Clone, Default)]
pub struct SettingsUiSession {
    /// 正在重命名的自定义主题 id（None = 未重命名）。
    pub rename_custom_id: Option<u64>,
    /// 主题重命名输入缓冲。
    pub rename_buffer: String,
    /// 设置窗口是否打开。
    pub show_settings: bool,
    /// 当前设置分类索引。
    pub settings_tab: usize,
    /// 设置搜索词。
    pub settings_search: String,
    /// 快捷键录制中（录制期间全局快捷键让位）。
    pub shortcut_recording: bool,
    /// 顶部栏自定义大号模态是否打开（打开时顶部栏进入布局编辑态）。
    pub show_top_bar_customize: bool,
    /// 打开自定义弹窗前的布局快照（取消/Esc 时恢复）。
    pub top_bar_customize_original: Option<Vec<String>>,
    /// 自定义顶部栏搜索词。
    pub top_bar_customize_search: String,
    /// 统一「自定义面板」窗口是否打开。
    pub show_panel_customize: bool,
    /// 自定义面板窗口默认选中的来源容器。
    pub panel_customize_source: PanelContainer,
    /// 自定义面板搜索词。
    pub panel_customize_search: String,
    /// 打开自定义面板窗口前的三容器布局快照。
    pub panel_customize_original: Option<PanelLayoutSnapshot>,
    /// 最近一次自定义面板写盘失败信息（保留窗口与布局供重试/取消）。
    pub panel_customize_error: Option<String>,
    /// 可用输出设备（运行时刷新）。
    pub available_devices: Vec<String>,
    /// 可用录音输入设备（运行时刷新）。
    pub available_input_devices: Vec<String>,
    /// 可用采样率（运行时刷新）。
    pub available_sample_rates: Vec<u32>,
    /// 可用 MIDI 输入端口（运行时刷新）。
    pub available_midi_inputs: Vec<String>,
    /// 软音源运行状态快照（应用层每帧同步）。
    pub soft_synth_status: SoftSynthStatusView,
    /// 设置页点击 Panic 后置位，应用层消费并清音。
    pub soft_synth_panic_request: bool,
    /// 设置页点击重试后置位，应用层重建软音源。
    pub soft_synth_retry_request: bool,
}
