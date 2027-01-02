use serde::{Deserialize, Serialize};

use crate::config::GlobalSfConfig;
use crate::profile::Profile;
use crate::quantize::QuantizePreset;
use crate::shortcuts::Keybindings;
use yinhe_midi::MidiImportEncoding;

pub mod edit;
pub mod layout;
pub mod persistence;
pub mod soft_synth;
pub mod theme;
pub mod top_bar;
pub mod ui_session;

pub use edit::{OverlapBlockedBehavior, QuickDeleteMode};
pub use layout::{
    FloatPanelState, LayoutSettings, MeterModuleKind, MeterModuleSlot, default_meter_modules,
};
pub use soft_synth::{DEFAULT_SOFT_SYNTH_PORT_NAME, DEFAULT_SOFT_SYNTH_VOLUME, SoftSynthSettings};
pub use theme::CustomTheme;
pub use top_bar::{TopBarIsland, TopBarLayout};
pub use ui_session::SettingsUiSession;

/// 文件对话框类别：每类可单独配置默认起始目录。
///
/// 键名会写进设置 JSON，重命名会丢失旧配置，因此保持稳定。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileDialogKind {
    /// 打开工程 / MIDI / 压缩包。
    Open,
    /// 导入音频到当前工程。
    ImportAudio,
    /// 导入 MIDI 到当前工程。
    ImportMidi,
    /// 选择工程封面图。
    CoverImage,
    /// 添加音色库（SoundFont）。
    SoundFont,
    /// 工程另存为。
    SaveProject,
    /// 导出 MIDI。
    ExportMidi,
    /// 导出音频。
    ExportAudio,
    /// 导出 MIDI 压缩包。
    ExportArchive,
    /// 导出 FL Studio 工程（.flp / .zip）。
    ExportFlp,
}

impl FileDialogKind {
    /// 设置页按此顺序展示。
    pub const ALL: [Self; 10] = [
        Self::Open,
        Self::ImportAudio,
        Self::ImportMidi,
        Self::CoverImage,
        Self::SoundFont,
        Self::SaveProject,
        Self::ExportMidi,
        Self::ExportAudio,
        Self::ExportArchive,
        Self::ExportFlp,
    ];
}

/// "最近修改的文件"列表上限
pub const RECENT_FILES_LIMIT: usize = 10;

fn default_lod_enabled() -> bool {
    true
}

/// 桌面默认使用 GPU 裁剪；旧配置里显式保存的 true/false 仍原样保留。
fn default_use_gpu_cull() -> bool {
    true
}

fn default_auto_save_enabled() -> bool {
    true
}

fn default_auto_save_interval_secs() -> u64 {
    300
}

fn default_record_monitor() -> bool {
    true
}

/// 字体微调（Hinting）默认开启：与 egui 默认一致，保持升级前观感。
fn default_font_hinting() -> bool {
    true
}

fn default_show_note_labels() -> bool {
    true
}

fn default_ignore_velocity() -> u8 {
    1
}

fn default_key_voice_limit() -> u32 {
    yinhe_types::DEFAULT_KEY_VOICE_LIMIT as u32
}

pub use yinhe_types::Interpolation;

/// PR 音符力度显示方式。
///
/// 编码会进入 GPU uniform（`velocity_fill_mode`），修改顺序必须同步 shader。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VelocityFillMode {
    /// 从音符底部向上填充（默认）。
    #[default]
    BottomUp,
    /// 从音符左侧向右填充。
    LeftToRight,
    /// 最初的方案：整块颜色按力度从浅到深。
    ColorFade,
}

impl VelocityFillMode {
    /// GPU uniform 编码：0=底部向上，1=从左向右，2=深浅颜色。
    pub fn shader_code(self) -> u32 {
        match self {
            Self::BottomUp => 0,
            Self::LeftToRight => 1,
            Self::ColorFade => 2,
        }
    }
}

fn default_clip_enabled() -> bool {
    false
}

/// 横向 PR 力度未填充区域相对音符本色的默认亮度系数。
pub const DEFAULT_NOTE_UNFILLED_FACTOR: f32 = 0.75;

fn default_note_unfilled_factor() -> f32 {
    DEFAULT_NOTE_UNFILLED_FACTOR
}

/// 方形锁定的基准时值默认值：1/16 分音符。
fn default_square_note_base() -> QuantizePreset {
    QuantizePreset::Fraction(1, 16)
}

/// 后台任务（自动保存 / MIDI 导入 / MIDI 导出）真正需要的配置。
///
/// 从 AudioSettings 拆出：autosave、poll、midi_import、midi7z 等任务不应
/// 反向依赖整个设置结构。`#[serde(flatten)]` 保证磁盘 JSON 仍是平铺字段，
/// 旧配置文件可直接读取。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FileTaskConfig {
    /// 允许与已有音符重叠。
    pub allow_overlapping_notes: bool,
    /// 重叠被阻止时的行为（跳过 / 截断 / 覆盖）。
    pub overlap_blocked_behavior: OverlapBlockedBehavior,
    /// MIDI 导入时文本事件的编码。
    pub midi_import_encoding: MidiImportEncoding,
    /// MIDI 导出时文本事件的编码。
    pub midi_export_encoding: MidiImportEncoding,
    /// 导出时写完整 RPN。
    pub midi_export_rpn_full: bool,
    /// 曲线插值密度（tick）。
    pub midi_export_curve_density: u32,
    /// 导出时按曲线插值补 CC。
    pub midi_export_curve_interpolate: bool,
    /// 导出时丢弃空轨（需 `midi_export_strip_empty_tracks_explicit` 同时为 true 才生效；
    /// 旧版本自动写入的 true 不再被当作本次主动选择）。
    pub midi_export_strip_empty_tracks: bool,
    /// 用户是否在本次配置中显式开启过空轨精简（旧配置缺省 false）。
    pub midi_export_strip_empty_tracks_explicit: bool,
    /// 导出时去重重叠音符。
    pub midi_export_dedup_overlaps: bool,
    /// 自动保存开关（定时备份到 autosave/）。
    pub auto_save_enabled: bool,
    /// 自动保存间隔（秒）。
    pub auto_save_interval_secs: u64,
}

impl Default for FileTaskConfig {
    fn default() -> Self {
        Self {
            allow_overlapping_notes: true,
            overlap_blocked_behavior: OverlapBlockedBehavior::default(),
            midi_import_encoding: MidiImportEncoding::Utf8,
            midi_export_encoding: MidiImportEncoding::Utf8,
            midi_export_rpn_full: true,
            midi_export_curve_density: 1,
            midi_export_curve_interpolate: false,
            midi_export_strip_empty_tracks: false,
            midi_export_strip_empty_tracks_explicit: false,
            midi_export_dedup_overlaps: false,
            auto_save_enabled: default_auto_save_enabled(),
            auto_save_interval_secs: default_auto_save_interval_secs(),
        }
    }
}

impl FileTaskConfig {
    /// 实际生效的“导出时丢弃空轨”：只有本次显式 opt-in 才启用；
    /// 旧配置里历史默认写入的 true 视为未选择，无损保留全部源轨。
    pub fn effective_midi_export_strip_empty_tracks(&self) -> bool {
        self.midi_export_strip_empty_tracks && self.midi_export_strip_empty_tracks_explicit
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    pub output_device_name: Option<String>,
    /// 录音输入设备名（None = 系统默认输入）。
    #[serde(default)]
    pub input_device_name: Option<String>,
    /// 录音时监听（输入直通输出；关 = 纯录制）。
    #[serde(default = "default_record_monitor")]
    pub record_monitor: bool,
    /// 录音延迟补偿（毫秒）：录音起点前移该值，抵消输入/输出延迟。
    #[serde(default)]
    pub record_offset_ms: f32,
    pub midi_input_device: Option<String>,
    pub sample_rate: u32,
    /// 忽略力度 ≤ 该值的音符（不发声）：0 = 不忽略，2 = 忽略力度 0~2。
    /// 默认 1（黑乐谱隐藏音符，对齐 xsynth-realtime 的 `ignore_range`）。
    #[serde(default = "default_ignore_velocity")]
    pub ignore_velocity: u8,
    pub default_sf2_path: String,
    pub global_sf_config: GlobalSfConfig,
    /// 每 (channel, key) 同时活跃 voice 上限（含 release 层）；0 = 无限制。
    /// 旧配置键名 `xsynth_layers` 通过 serde alias 兼容读取。
    #[serde(default = "default_key_voice_limit", alias = "xsynth_layers")]
    pub key_voice_limit: u32,
    /// 全局最大复音数（0 = 自动，使用 `DEFAULT_MAX_VOICES`）。
    /// 实时播放另有自适应预算在用户上限以下动态收缩。
    #[serde(default)]
    pub max_voices: u32,
    pub buffer_size: u32,
    pub automation_event_density: u32,
    pub note_outline: bool,
    /// PR 音符上是否显示音名标签（默认显示；关闭后跳过图集与文本绘制）。
    #[serde(default = "default_show_note_labels")]
    pub show_note_labels: bool,
    /// PR 力度未填充背景相对音符本色的亮度系数（0..=1）。
    #[serde(default = "default_note_unfilled_factor")]
    pub note_unfilled_factor: f32,
    /// PR 音符力度显示方式：底部向上填充 / 从左向右填充 / 深浅颜色。
    pub velocity_fill_mode: VelocityFillMode,
    /// 文件/任务侧配置（自动保存、MIDI 导入导出、重叠策略）。
    #[serde(flatten)]
    pub file_tasks: FileTaskConfig,
    pub quick_delete_mode: QuickDeleteMode,
    /// 总开关：关闭后隐藏 AR Clip 块并禁用 Clip 编辑/进入 CLIP。
    #[serde(default = "default_clip_enabled")]
    pub clip_enabled: bool,
    pub min_border_width: f32,
    /// 采样插值方式（默认最近邻，与 xsynth 默认一致；见 [`Interpolation`]）。
    #[serde(default)]
    pub interpolation: Interpolation,
    /// 是否启用 GPU 裁剪。缺字段（历史配置）按新默认 true；已有显式值原样尊重。
    #[serde(default = "default_use_gpu_cull")]
    pub use_gpu_cull: bool,
    pub locale: String,
    pub theme_base: yinhe_theme::base::BaseColors,
    pub theme_preset: String,
    /// 新主题配置（OKLCH 连续明度/染色/对比度/强调色，亮暗各一套明度）。
    /// `None` 仅为旧配置文件未迁移时的回落：按 `theme_base` 派生。
    #[serde(default)]
    pub theme_config: Option<yinhe_theme::ThemeConfig>,
    /// 明暗显示模式（独立于主题身份，切换模式不修改主题配置）。
    #[serde(default)]
    pub theme_mode: yinhe_theme::ThemeMode,
    #[serde(default)]
    pub custom_themes: Vec<CustomTheme>,
    #[serde(default)]
    pub favorite_themes: Vec<String>,
    /// 收藏的插件（`PluginEntry.id`；插件选择器的 star 标记，跨工程持久化）。
    #[serde(default)]
    pub favorite_plugins: Vec<String>,
    pub ui_scale: f32,
    pub font_scale: f32,
    /// 字体微调（Hinting）：开（默认）= 字形轮廓对齐像素网格，小字号更锐利；
    /// 关 = 保留字体原始轮廓，文字更柔和。经 `Visuals::text_options.font_hinting` 生效。
    #[serde(default = "default_font_hinting")]
    pub font_hinting: bool,
    /// 是否启用 LOD 摘要层（缩小视图时用摘要段替代逐音符绘制）。
    #[serde(default = "default_lod_enabled")]
    pub lod_enabled: bool,
    /// PR 其他轨道去色：仅选中轨保留彩色（不影响 AR）。
    #[serde(default)]
    pub gray_other_tracks: bool,
    /// PR「方形比例锁定」：选定分音符 / tick 的时值显示为正方形（宽 = 行高）。
    #[serde(default)]
    pub square_note_lock: bool,
    /// 方形锁定的基准时值（Fraction = 几分音符；Absolute = tick 数）。
    #[serde(default = "default_square_note_base")]
    pub square_note_base: QuantizePreset,
    /// 工作区配置档（全局，不写进工程）。
    #[serde(default)]
    pub profile: Profile,
    pub layout: LayoutSettings,
    /// DAW 工作区独立布局（切回时恢复；None = 还没切过）。
    #[serde(default)]
    pub daw_layout: Option<LayoutSettings>,
    /// 黑乐谱工作区独立布局。
    #[serde(default)]
    pub black_midi_layout: Option<LayoutSettings>,
    pub keybindings: Keybindings,
    /// 顶部操作栏统一图钉布局（所有菜单动作唯一数据源）。
    #[serde(default)]
    pub top_bar: TopBarLayout,
    /// 「写入自动化」开关：开 = 拖动效果器旋钮时写入自动化 lane；
    /// 关（默认）= 只实时预览声音，不改自动化。
    #[serde(default)]
    pub automation_write: bool,
    /// 「暂停回到起点」开关：开 = 暂停后光标回到本次播放的起点；
    /// 关（默认）= 停在原地，可从暂停处继续播放。只影响暂停，停止仍回到工程开头。
    #[serde(default)]
    pub pause_return_to_start: bool,
    pub recent_files: Vec<String>,
    /// 各类文件对话框的默认起始目录；空 = 跟随系统上次打开的目录。
    #[serde(default)]
    pub dialog_dirs: std::collections::HashMap<FileDialogKind, String>,
    /// 「最近修改的文件」各自上次打开时间（Unix 秒）。旧配置无此项 → 空，
    /// 这些旧记录在讲解里只显示路径、不显示时间。
    #[serde(default)]
    pub recent_file_times: std::collections::HashMap<String, i64>,
    /// Yinhe Synth 独立软音源配置（应用级，不写进工程文件）。
    #[serde(default)]
    pub soft_synth: SoftSynthSettings,
    /// 运行时 UI 会话态（设置窗口/快捷键录制/设备枚举），不落盘。
    #[serde(skip)]
    pub ui_session: SettingsUiSession,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            output_device_name: None,
            input_device_name: None,
            record_monitor: default_record_monitor(),
            record_offset_ms: 0.0,
            midi_input_device: None,
            sample_rate: 48000,
            ignore_velocity: default_ignore_velocity(),
            default_sf2_path: String::new(),
            global_sf_config: GlobalSfConfig::builtin_default(),
            key_voice_limit: default_key_voice_limit(),
            max_voices: 0,
            buffer_size: 0,
            min_border_width: 0.0,
            automation_event_density: 1,
            note_outline: true,
            show_note_labels: true,
            note_unfilled_factor: DEFAULT_NOTE_UNFILLED_FACTOR,
            velocity_fill_mode: VelocityFillMode::BottomUp,
            file_tasks: FileTaskConfig::default(),
            quick_delete_mode: QuickDeleteMode::default(),
            clip_enabled: default_clip_enabled(),
            interpolation: Interpolation::default(),
            use_gpu_cull: default_use_gpu_cull(),
            locale: "zh-CN".to_string(),
            theme_base: yinhe_theme::base::BaseColors::DARK,
            theme_preset: "graphite".to_string(),
            theme_config: Some(yinhe_theme::ThemeConfig::GRAPHITE),
            theme_mode: yinhe_theme::ThemeMode::Dark,
            custom_themes: Vec::new(),
            favorite_themes: Vec::new(),
            favorite_plugins: Vec::new(),
            ui_scale: 1.0,
            font_scale: 1.0,
            font_hinting: default_font_hinting(),
            lod_enabled: true,
            gray_other_tracks: false,
            square_note_lock: false,
            square_note_base: default_square_note_base(),
            layout: LayoutSettings::default(),
            profile: Profile::Daw,
            daw_layout: None,
            black_midi_layout: None,
            keybindings: Keybindings::default(),
            top_bar: TopBarLayout::default(),
            automation_write: false,
            pause_return_to_start: false,
            recent_files: Vec::new(),
            dialog_dirs: std::collections::HashMap::new(),
            recent_file_times: std::collections::HashMap::new(),
            soft_synth: SoftSynthSettings::default(),
            ui_session: SettingsUiSession::default(),
        }
    }
}

impl AudioSettings {
    /// 当前生效的主题配置：新配置优先；旧配置回落到 `theme_base` 迁移。
    pub fn active_theme_config(&self) -> yinhe_theme::ThemeConfig {
        self.theme_config
            .unwrap_or_else(|| yinhe_theme::ThemeConfig::from_base(self.theme_base))
    }

    /// 统一复音配置：保留持久化编码语义，由调用方按平台解析默认上限。
    pub fn polyphony_config(&self) -> yinhe_types::PolyphonyConfig {
        yinhe_types::PolyphonyConfig::from_raw(self.key_voice_limit, self.max_voices)
    }

    /// 桌面默认上限下解析后的复音上限（启动/设置/预览/导出共用）。
    pub fn polyphony_limits(&self) -> yinhe_types::PolyphonyLimits {
        self.polyphony_config()
            .resolve(yinhe_types::DEFAULT_MAX_VOICES)
    }

    /// 每键活跃 voice 上限（0 编码为无限制 None）。
    pub fn key_voice_limit_option(&self) -> Option<usize> {
        self.polyphony_config().per_key_limit()
    }

    /// 力度是否可听：≤ `ignore_velocity` 的音符不发声（播放与编辑器试听一致）。
    pub fn is_velocity_audible(&self, velocity: u8) -> bool {
        velocity > self.ignore_velocity
    }

    /// 某个文件对话框配置的默认目录；未配置或清零时返回 `None`。
    pub fn dialog_dir(&self, kind: FileDialogKind) -> Option<&str> {
        self.dialog_dirs
            .get(&kind)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_voice_limit_renames_xsynth_layers_and_defaults() {
        let s = AudioSettings::default();
        assert_eq!(
            s.key_voice_limit,
            yinhe_types::DEFAULT_KEY_VOICE_LIMIT as u32
        );
        assert_eq!(
            s.key_voice_limit_option(),
            Some(yinhe_types::DEFAULT_KEY_VOICE_LIMIT)
        );

        // 旧配置 xsynth_layers 通过 alias 读取。
        let mut v = serde_json::to_value(&s).expect("serialize");
        let obj = v.as_object_mut().expect("object");
        let val = obj.remove("key_voice_limit").expect("new field present");
        obj.insert("xsynth_layers".into(), val);
        let old: AudioSettings = serde_json::from_value(v).expect("old field alias loads");
        assert_eq!(
            old.key_voice_limit,
            yinhe_types::DEFAULT_KEY_VOICE_LIMIT as u32
        );

        // 缺字段回默认值；0 编码为无限制。
        let mut v = serde_json::to_value(&s).expect("serialize");
        v.as_object_mut().unwrap().remove("key_voice_limit");
        let back: AudioSettings = serde_json::from_value(v).expect("missing field loads");
        assert_eq!(
            back.key_voice_limit,
            yinhe_types::DEFAULT_KEY_VOICE_LIMIT as u32
        );
        let unlimited = AudioSettings {
            key_voice_limit: 0,
            ..Default::default()
        };
        assert_eq!(unlimited.key_voice_limit_option(), None);
        assert_eq!(unlimited.polyphony_limits().per_key_limit(), None);
        assert_eq!(
            unlimited.polyphony_limits().global_limit(),
            yinhe_types::DEFAULT_MAX_VOICES,
            "max_voices=0 必须解析为默认上限"
        );
        let fixed = AudioSettings {
            key_voice_limit: 8,
            max_voices: 512,
            ..Default::default()
        };
        assert_eq!(
            fixed.polyphony_limits(),
            yinhe_types::PolyphonyLimits::new(Some(8), 512)
        );
    }

    #[test]
    fn clip_enabled_defaults_false_for_old_saves() {
        // 实验性 Clip 默认关闭；旧存档缺字段也必须能反序列化
        let mut v = serde_json::to_value(AudioSettings::default()).expect("serialize default");
        v.as_object_mut()
            .expect("settings serializes to object")
            .remove("clip_enabled");
        let s: AudioSettings = serde_json::from_value(v).expect("old save without flag loads");
        assert!(!s.clip_enabled);
    }

    #[test]
    fn velocity_fill_mode_defaults_to_bottom_up_for_old_saves() {
        // 旧存档缺字段必须能反序列化，且默认 = 底部向上填充。
        let mut v = serde_json::to_value(AudioSettings::default()).expect("serialize default");
        v.as_object_mut()
            .expect("settings serializes to object")
            .remove("velocity_fill_mode");
        let s: AudioSettings = serde_json::from_value(v).expect("old save without flag loads");
        assert_eq!(s.velocity_fill_mode, VelocityFillMode::BottomUp);
    }

    #[test]
    fn note_unfilled_factor_defaults_to_75_for_old_saves() {
        let mut v = serde_json::to_value(AudioSettings::default()).expect("serialize default");
        v.as_object_mut()
            .expect("settings serializes to object")
            .remove("note_unfilled_factor");
        let s: AudioSettings = serde_json::from_value(v).expect("old save without field loads");
        assert_eq!(s.note_unfilled_factor, DEFAULT_NOTE_UNFILLED_FACTOR);
    }

    #[test]
    fn ignore_velocity_defaults_to_one_for_old_saves() {
        // 旧存档缺字段必须能反序列化，且默认为 1（忽略力度 ≤1）
        let mut v = serde_json::to_value(AudioSettings::default()).expect("serialize default");
        v.as_object_mut()
            .expect("settings serializes to object")
            .remove("ignore_velocity");
        let s: AudioSettings = serde_json::from_value(v).expect("old save without flag loads");
        assert_eq!(s.ignore_velocity, 1);
    }

    #[test]
    fn pause_return_to_start_defaults_false_for_old_saves() {
        // 旧存档缺字段必须能反序列化，且默认 = 暂停停在原地（原有行为）。
        let mut v = serde_json::to_value(AudioSettings::default()).expect("serialize default");
        v.as_object_mut()
            .expect("settings serializes to object")
            .remove("pause_return_to_start");
        let s: AudioSettings = serde_json::from_value(v).expect("old save without flag loads");
        assert!(!s.pause_return_to_start);
    }

    #[test]
    fn square_note_lock_defaults_off_for_old_saves() {
        // 旧存档缺这两个字段：锁定默认关闭，基准时值默认 1/16。
        let mut v = serde_json::to_value(AudioSettings::default()).expect("serialize default");
        let obj = v.as_object_mut().expect("settings serializes to object");
        obj.remove("square_note_lock");
        obj.remove("square_note_base");
        let s: AudioSettings = serde_json::from_value(v).expect("old save without flag loads");
        assert!(!s.square_note_lock);
        assert_eq!(s.square_note_base, QuantizePreset::Fraction(1, 16));
    }

    /// 基准时值来回读写：Fraction / Absolute 都要原样回来（设置落盘用）。
    #[test]
    fn square_note_base_roundtrips() {
        for base in [
            QuantizePreset::Fraction(1, 16),
            QuantizePreset::Fraction(1, 8),
            QuantizePreset::Absolute(120),
        ] {
            let s = AudioSettings {
                square_note_lock: true,
                square_note_base: base,
                ..AudioSettings::default()
            };
            let json = serde_json::to_string(&s).expect("serialize");
            let back: AudioSettings = serde_json::from_str(&json).expect("deserialize");
            assert!(back.square_note_lock);
            assert_eq!(back.square_note_base, base);
        }
    }

    #[test]
    fn velocity_audible_follows_ignore_threshold() {
        let mut s = AudioSettings::default();
        assert!(!s.is_velocity_audible(1), "默认忽略力度 1");
        assert!(s.is_velocity_audible(2));
        s.ignore_velocity = 0;
        assert!(s.is_velocity_audible(1), "0 = 不忽略");
        s.ignore_velocity = 2;
        assert!(!s.is_velocity_audible(2), "忽略力度 ≤2");
        assert!(s.is_velocity_audible(3));
    }

    /// 旧配置（`use_gpu_synth: bool` 字段）加载：未知字段忽略。
    #[test]
    fn legacy_use_gpu_synth_field_is_ignored() {
        let mut v = serde_json::to_value(AudioSettings::default()).expect("serialize default");
        v.as_object_mut()
            .expect("settings serializes to object")
            .insert("use_gpu_synth".into(), serde_json::Value::Bool(true));
        serde_json::from_value::<AudioSettings>(v).expect("old save with use_gpu_synth loads");
    }

    #[test]
    fn dialog_dirs_roundtrip_and_defaults_empty_for_old_saves() {
        let mut s = AudioSettings::default();
        s.dialog_dirs
            .insert(FileDialogKind::ExportAudio, "/tmp/yinhe-export".to_string());
        let json = serde_json::to_string(&s).expect("serialize settings");
        let back: AudioSettings = serde_json::from_str(&json).expect("load settings");
        assert_eq!(
            back.dialog_dir(FileDialogKind::ExportAudio),
            Some("/tmp/yinhe-export")
        );
        assert_eq!(back.dialog_dir(FileDialogKind::ExportMidi), None);

        // 旧配置没有 dialog_dirs 字段也要能加载。
        let mut v = serde_json::to_value(AudioSettings::default()).expect("serialize default");
        v.as_object_mut()
            .expect("settings serializes to object")
            .remove("dialog_dirs");
        let old: AudioSettings = serde_json::from_value(v).expect("old save loads");
        assert!(old.dialog_dirs.is_empty());
    }
}

#[cfg(test)]
mod file_task_config_tests {
    use super::*;

    /// 磁盘 JSON 仍是平铺字段：拆子结构不能改变配置文件格式。
    #[test]
    fn flat_json_keys_survive_split() {
        let s = AudioSettings::default();
        let v = serde_json::to_value(&s).expect("serialize");
        let obj = v.as_object().expect("object");
        for key in [
            "auto_save_enabled",
            "auto_save_interval_secs",
            "midi_import_encoding",
            "midi_export_encoding",
            "midi_export_rpn_full",
            "midi_export_curve_density",
            "midi_export_curve_interpolate",
            "midi_export_strip_empty_tracks",
            "midi_export_dedup_overlaps",
            "allow_overlapping_notes",
            "overlap_blocked_behavior",
        ] {
            assert!(obj.contains_key(key), "顶层字段 {key} 不应被嵌套改名");
        }
        assert!(
            !obj.contains_key("file_tasks"),
            "子结构必须 flatten，不能写出嵌套对象"
        );
    }

    /// 读写往返：改了任务配置后，序列化再解析必须原样回来。
    #[test]
    fn file_task_config_roundtrip() {
        let mut s = AudioSettings::default();
        s.file_tasks.auto_save_enabled = true;
        s.file_tasks.auto_save_interval_secs = 123;
        s.file_tasks.midi_import_encoding = MidiImportEncoding::Gbk;
        s.file_tasks.midi_export_dedup_overlaps = true;
        s.file_tasks.allow_overlapping_notes = false;

        let json = serde_json::to_string(&s).expect("serialize");
        let back: AudioSettings = serde_json::from_str(&json).expect("deserialize");
        assert!(back.file_tasks.auto_save_enabled);
        assert_eq!(back.file_tasks.auto_save_interval_secs, 123);
        assert_eq!(
            back.file_tasks.midi_import_encoding,
            MidiImportEncoding::Gbk
        );
        assert!(back.file_tasks.midi_export_dedup_overlaps);
        assert!(!back.file_tasks.allow_overlapping_notes);
    }

    /// 旧配置缺这些字段：按默认值加载（不报错）。
    #[test]
    fn old_saves_default_file_task_config() {
        let mut v = serde_json::to_value(AudioSettings::default()).expect("serialize default");
        let obj = v.as_object_mut().expect("object");
        for key in [
            "auto_save_enabled",
            "auto_save_interval_secs",
            "midi_import_encoding",
            "midi_export_rpn_full",
            "allow_overlapping_notes",
        ] {
            obj.remove(key);
        }
        let s: AudioSettings = serde_json::from_value(v).expect("old save loads");
        let d = FileTaskConfig::default();
        assert_eq!(s.file_tasks.auto_save_enabled, d.auto_save_enabled);
        assert_eq!(
            s.file_tasks.auto_save_interval_secs,
            d.auto_save_interval_secs
        );
        assert_eq!(s.file_tasks.midi_import_encoding, d.midi_import_encoding);
        assert_eq!(s.file_tasks.midi_export_rpn_full, d.midi_export_rpn_full);
        assert_eq!(
            s.file_tasks.allow_overlapping_notes,
            d.allow_overlapping_notes
        );
    }
}

/// 旧配置迁移：补齐 `theme_config` 与自定义主题的 `config`，把旧默认预设名映射到新预设，
/// 并按 `legacy_mode`（旧配置无 `theme_mode` 字段时由原底色/明度推导）恢复明暗模式（幂等）。
pub(crate) fn migrate_legacy_theme(
    s: &mut AudioSettings,
    legacy_mode: Option<yinhe_theme::ThemeMode>,
) {
    if s.theme_preset == "ink-wash" {
        s.theme_preset = "graphite".to_string();
    }
    if s.favorite_themes.iter().any(|n| n == "ink-wash") {
        for name in &mut s.favorite_themes {
            if name == "ink-wash" {
                *name = "graphite".to_string();
            }
        }
    }
    let missing_config = s.theme_config.is_none();
    if missing_config {
        // 旧预设名能对应到新 7 预设时直接采用预设配置（如默认 ink-wash → graphite），
        // 其余（旧版其余预设名、自定义 id）从旧 base 迁移以保留原外观。
        s.theme_config = Some(
            yinhe_theme::ThemeConfig::preset_by_name(&s.theme_preset)
                .unwrap_or_else(|| yinhe_theme::ThemeConfig::from_base(s.theme_base)),
        );
    }
    if let Some(mode) = legacy_mode {
        s.theme_mode = mode;
    } else if missing_config {
        // 直接反序列化旧 JSON 且未提供隐藏模式提示时，仍按旧底色恢复极性。
        s.theme_mode = yinhe_theme::ThemeMode::from_legacy_bg(s.theme_base.bg);
    }
    for ct in &mut s.custom_themes {
        if ct.config.is_none() {
            ct.config = Some(yinhe_theme::ThemeConfig::from_base(ct.base));
        }
    }
}

#[cfg(test)]
mod theme_migration_tests {
    use super::*;
    use yinhe_theme::base::BaseColors;
    use yinhe_theme::{ThemeConfig, ThemeLightness, ThemeMode};

    #[test]
    fn old_save_without_theme_config_migrates_default_preset() {
        let mut s = AudioSettings {
            theme_config: None,
            theme_preset: "ink-wash".to_string(),
            theme_base: BaseColors::DARK,
            ..AudioSettings::default()
        };
        s.custom_themes.push(CustomTheme {
            id: 7,
            name: "自定义 7".to_string(),
            base: BaseColors::LIGHT_WARM,
            config: None,
        });
        migrate_legacy_theme(&mut s, Some(ThemeMode::Dark));
        assert_eq!(s.theme_preset, "graphite");
        assert_eq!(s.theme_mode, ThemeMode::Dark);
        assert_eq!(s.theme_config, Some(ThemeConfig::GRAPHITE));
        assert_eq!(s.custom_themes[0].id, 7);
        assert_eq!(s.custom_themes[0].name, "自定义 7");
        assert_eq!(
            s.custom_themes[0].config,
            Some(ThemeConfig::from_base(BaseColors::LIGHT_WARM))
        );
        // 幂等：再跑一次不改变已迁移配置
        let before = s.theme_config;
        let before_mode = s.theme_mode;
        migrate_legacy_theme(&mut s, None);
        assert_eq!(s.theme_config, before);
        assert_eq!(s.theme_mode, before_mode);
    }

    #[test]
    fn old_unknown_preset_keeps_colors_from_theme_base() {
        let mut s = AudioSettings {
            theme_config: None,
            theme_preset: "rice-paper".to_string(),
            theme_base: BaseColors::LIGHT_WARM,
            ..AudioSettings::default()
        };
        migrate_legacy_theme(&mut s, None);
        assert_eq!(s.theme_preset, "rice-paper");
        assert_eq!(
            s.theme_mode,
            ThemeMode::from_legacy_bg(BaseColors::LIGHT_WARM.bg)
        );
        assert_eq!(
            s.theme_config,
            Some(ThemeConfig::from_base(BaseColors::LIGHT_WARM))
        );
    }

    #[test]
    fn legacy_json_without_theme_config_loads_and_migrates() {
        let mut v = serde_json::to_value(AudioSettings::default()).expect("serialize");
        let obj = v.as_object_mut().expect("object");
        obj.remove("theme_config");
        obj.remove("theme_mode");
        obj.insert("theme_preset".to_string(), serde_json::json!("ink-wash"));
        let mut s: AudioSettings = serde_json::from_value(v).expect("old save loads");
        assert!(s.theme_config.is_none());
        assert_eq!(
            s.active_theme_config(),
            ThemeConfig::from_base(s.theme_base)
        );
        migrate_legacy_theme(&mut s, Some(ThemeMode::Dark));
        assert_eq!(s.theme_mode, ThemeMode::Dark);
        assert_eq!(s.active_theme_config(), ThemeConfig::GRAPHITE);
    }

    #[test]
    fn legacy_json_with_old_theme_config_migrates_light_mode() {
        let mut v = serde_json::to_value(AudioSettings::default()).expect("serialize");
        let obj = v.as_object_mut().expect("object");
        obj.remove("theme_mode");
        obj.insert(
            "theme_config".to_string(),
            serde_json::json!({
                "lightness": 0.925,
                "tint_hue": 85.0,
                "tint_chroma": 0.016,
                "contrast": 1.0,
                "accent_hue": 250.0,
                "accent_chroma": 0.12,
                "canvas_lightness": 0.925
            }),
        );
        obj.insert("theme_preset".to_string(), serde_json::json!("paper"));
        let mut s: AudioSettings = serde_json::from_value(v).expect("old save loads");
        let loaded = s.theme_config.expect("legacy config migrated");
        assert_eq!(loaded.light.lightness, 0.925);
        assert_eq!(loaded.light.canvas_color, None, "旧跟随值迁移为自动跟随");
        assert_eq!(loaded.dark, ThemeConfig::GRAPHITE.dark);
        assert_eq!(s.theme_mode, ThemeMode::Dark, "缺省等待迁移决定");

        let legacy_mode = ThemeMode::from_legacy_lightness(0.925);
        assert_eq!(legacy_mode, ThemeMode::Light);
        migrate_legacy_theme(&mut s, Some(legacy_mode));
        assert_eq!(s.theme_mode, ThemeMode::Light);
        let resolved = s.active_theme_config().resolve(s.theme_mode);
        assert!(!resolved.dark_mode, "迁移后保持原亮色外观");
        assert_eq!(resolved.resolved_lightness, 0.925);
    }

    #[test]
    fn custom_theme_ids_and_configs_survive_roundtrip() {
        let mut s = AudioSettings {
            theme_mode: ThemeMode::Light,
            ..AudioSettings::default()
        };
        let cfg = ThemeConfig {
            contrast: 1.1,
            light: ThemeLightness {
                lightness: 0.90,
                canvas_color: Some(yinhe_theme::base::Rgba::new(30, 30, 30, 255)),
            },
            dark: ThemeLightness {
                lightness: 0.20,
                canvas_color: None,
            },
            ..ThemeConfig::PAPER
        };
        s.custom_themes.push(CustomTheme {
            id: 42,
            name: "自定义 42".to_string(),
            base: BaseColors::DARK,
            config: Some(cfg),
        });
        let json = serde_json::to_string(&s).expect("serialize");
        let mut back: AudioSettings = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back.theme_mode, ThemeMode::Light);
        assert_eq!(back.custom_themes.len(), 1);
        assert_eq!(back.custom_themes[0].id, 42);
        assert_eq!(back.custom_themes[0].config, Some(cfg));
        // 新配置迁移幂等，不会合并或改写自定义主题
        migrate_legacy_theme(&mut back, None);
        assert_eq!(back.custom_themes.len(), 1);
        assert_eq!(back.custom_themes[0].id, 42);
        assert_eq!(back.custom_themes[0].config, Some(cfg));
        assert_eq!(back.theme_mode, ThemeMode::Light);
    }
    #[test]
    fn use_gpu_cull_defaults_gpu_for_new_and_old_saves_but_keeps_explicit_values() {
        // 新建配置 / 恢复默认：默认 GPU 裁剪。
        assert!(AudioSettings::default().use_gpu_cull);

        // 旧存档缺字段：按新默认 GPU。
        let mut v = serde_json::to_value(AudioSettings::default()).expect("serialize default");
        v.as_object_mut()
            .expect("settings serializes to object")
            .remove("use_gpu_cull");
        let missing: AudioSettings =
            serde_json::from_value(v).expect("old save without use_gpu_cull loads");
        assert!(missing.use_gpu_cull, "缺字段必须默认 GPU 裁剪");

        // 已有显式 false（历史 CPU 用户）与显式 true 原样保留。
        let explicit_false: AudioSettings =
            serde_json::from_value(serde_json::json!({"use_gpu_cull": false}))
                .expect("explicit false loads");
        assert!(!explicit_false.use_gpu_cull, "旧 false 不得被改成 true");
        let explicit_true: AudioSettings =
            serde_json::from_value(serde_json::json!({"use_gpu_cull": true}))
                .expect("explicit true loads");
        assert!(explicit_true.use_gpu_cull);

        // 序列化再反序列化保持原值，不把默认 true 写回覆盖 false。
        for value in [true, false] {
            let settings = AudioSettings {
                use_gpu_cull: value,
                ..Default::default()
            };
            let json = serde_json::to_string(&settings).expect("serialize");
            let back: AudioSettings = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(back.use_gpu_cull, value);
        }
    }

    #[test]
    fn font_hinting_defaults_on_for_old_saves_and_keeps_explicit_off() {
        // 新建配置 / 恢复默认：Hinting 开启（保持升级前观感）。
        assert!(AudioSettings::default().font_hinting);

        // 旧存档没有 font_hinting 字段：按开启处理。
        let mut v = serde_json::to_value(AudioSettings::default()).expect("serialize default");
        v.as_object_mut()
            .expect("settings serializes to object")
            .remove("font_hinting");
        let missing: AudioSettings =
            serde_json::from_value(v).expect("old save without font_hinting loads");
        assert!(missing.font_hinting, "缺字段必须默认开启 Hinting");

        // 显式关闭必须原样保留（不能被默认值或旧配置迁移覆盖）。
        let explicit_off: AudioSettings =
            serde_json::from_value(serde_json::json!({"font_hinting": false}))
                .expect("explicit false loads");
        assert!(!explicit_off.font_hinting);
        for value in [true, false] {
            let settings = AudioSettings {
                font_hinting: value,
                ..Default::default()
            };
            let json = serde_json::to_string(&settings).expect("serialize");
            let back: AudioSettings = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(back.font_hinting, value);
        }
    }
}
