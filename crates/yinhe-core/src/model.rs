//! YinModel + TrackData + ConductorData + ProjectMeta + rebuild logic.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::audio_warp::WarpMap;
use crate::clip::Clip;
use crate::events::NoteEvent;
use crate::tempo_map::{TempoMap, TempoSegment, mpq_from_bpm, recompute_tempo_start_times};
use yinhe_types::{
    ApGroupId, AutomationLane, AutomationTarget, KEY_COUNT, LogicalChannelId, MirinaeRegion,
    NoteBucket, PcEvent, RackId, RegionId,
};

// =========================================================
//  Conductor
// =========================================================

/// Global score-level events.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConductorData {
    /// Tempo 走 AutomationLane（与 CC/PB/RPN 一致），存于 `target == AutomationTarget::Tempo`。
    /// `events[i].value` 直接装 bpm（f32）。
    pub tempo: AutomationLane,
    pub time_sig: Vec<yinhe_types::TimeSigEvent>,
    /// 调号事件（MIDI Meta FF 59）。全局级，放 conductor。
    #[serde(default)]
    pub key_sig: Vec<yinhe_types::KeySigEvent>,
    /// 标记事件（MIDI Meta FF 06/07）。全局级，放 conductor。
    #[serde(default)]
    pub markers: Vec<yinhe_types::MarkerEvent>,
    /// 歌词事件（MIDI Meta FF 05）。SMF 允许歌词放在 track 0（conductor），
    /// 也可放在普通轨。这里收集 track 0 的歌词；普通轨歌词仍在 TrackData.lyrics。
    #[serde(default)]
    pub lyrics: Vec<yinhe_types::LyricsEvent>,
    /// 和弦事件（非 SMF 标准，仅在 .yin 格式存活）。
    /// conductor 级和弦，per-track 和弦在 TrackData.chord。
    #[serde(default)]
    pub chord: Vec<yinhe_types::ChordEvent>,
}

impl Default for ConductorData {
    fn default() -> Self {
        Self {
            tempo: AutomationLane {
                target: AutomationTarget::Tempo,
                track: 0,
                events: Vec::new(),
            },
            time_sig: Vec::new(),
            key_sig: Vec::new(),
            markers: Vec::new(),
            lyrics: Vec::new(),
            chord: Vec::new(),
        }
    }
}

// =========================================================
//  TrackData
// =========================================================

/// 音轨默认颜色（未设置颜色事件时的占位值，UI 显示时回退到调色板）。
/// RGBA，alpha 默认不透明。
pub const DEFAULT_TRACK_COLOR: [f32; 4] = [0.5, 0.5, 0.5, 1.0];

/// 音轨可承载的内容种类（权限模型的唯一判定入口）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackContent {
    Notes,
    AudioClips,
    Automation,
}

/// 一种音轨能承载哪些内容。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrackCapabilities {
    pub notes: bool,
    pub audio_clips: bool,
    pub automation: bool,
}

impl TrackCapabilities {
    pub const fn allows(self, content: TrackContent) -> bool {
        match content {
            TrackContent::Notes => self.notes,
            TrackContent::AudioClips => self.audio_clips,
            TrackContent::Automation => self.automation,
        }
    }
}

/// 音轨种类。MIDI 轨按 port/channel（A01..P16，256 通道）路由到该通道的乐器：
/// 默认 XSynth（内置），可挂载 CLAP/VST3 插件乐器覆盖；
/// 音频轨走内嵌音频素材的片段回放（按 audio_channel 路由，独立命名空间）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackKind {
    #[default]
    Midi,
    Audio,
    /// 文件夹轨：不装音符，按 `folder_depth` 包含后续子轨。
    /// 只是轨道组织容器（折叠/色带/批量操作），没有混音通道，不参与音频路由。
    Folder,
    /// Master：全局事件 + 音频总输出，强制唯一，不能装音符。
    Master,
}

impl TrackKind {
    /// 三档权限：内容轨（音符/音频 + 自动化）、仅自动化（Master）、无内容（Folder）。
    pub const fn capabilities(self) -> TrackCapabilities {
        match self {
            Self::Midi => TrackCapabilities {
                notes: true,
                audio_clips: false,
                automation: true,
            },
            Self::Audio => TrackCapabilities {
                notes: false,
                audio_clips: true,
                automation: true,
            },
            // Master 的自动化是 Conductor 主行上的 Tempo（全局唯一），
            // 不在 TrackData.automation_lanes 里；轨道 lane 迁移时视为不可承载。
            Self::Master => TrackCapabilities {
                notes: false,
                audio_clips: false,
                automation: false,
            },
            Self::Folder => TrackCapabilities {
                notes: false,
                audio_clips: false,
                automation: false,
            },
        }
    }

    pub const fn allows(self, content: TrackContent) -> bool {
        self.capabilities().allows(content)
    }
}

// =========================================================
//  Audio source / clip
// =========================================================

/// 工程内嵌的音频素材（导入或录音产生）。
///
/// `data` 是**原始文件字节**（wav/mp3/flac/ogg/m4a），随 `.yin` 存档内嵌，
/// 保证工程自包含可移植。运行时解码后的 PCM 与波形峰值是派生数据，
/// 不放进模型（见 yinhe-audio 的 `AudioLibrary`）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AudioSource {
    /// 工程内唯一 id（片段用 `AudioClip::source` 引用）。
    pub uuid: String,
    /// 显示名（原文件名）。
    pub name: String,
    /// 原始文件字节。`Arc` 共享，编辑模型时不做深拷贝。
    pub data: Arc<Vec<u8>>,
    /// 原始时长（秒），供 UI 显示/裁剪上限。
    pub duration_seconds: f64,
}

/// 音频片段：在绝对时间轴上播放素材的一段（时间基准 = 秒，不受 BPM 影响）。
///
/// 所有时间都相对工程时间线，与 tempo 无关（用户选定的语义）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioClip {
    /// 工程内唯一片段 id（选择/undo 引用）。
    pub id: u32,
    /// 引用的 `AudioSource::uuid`。
    pub source: String,
    /// 时间线起点（秒）。
    pub start_seconds: f64,
    /// 素材内起点偏移（秒）。
    pub offset_seconds: f64,
    /// 播放时长（秒）。
    pub duration_seconds: f64,
    /// 线性增益（1.0 = 0 dB）。
    #[serde(default = "default_audio_gain")]
    pub gain: f32,
    /// 淡入时长（秒，0 = 无）。
    #[serde(default)]
    pub fade_in_seconds: f64,
    /// 淡出时长（秒，0 = 无）。
    #[serde(default)]
    pub fade_out_seconds: f64,
    /// 反向播放（只翻标志，不改 PCM）。
    #[serde(default)]
    pub reversed: bool,
    /// 时间线起点（beat，工程起点为 0）。`Some` = beat 主时基；旧工程为 None
    /// （秒域原样播放，加载后由 `rebuild_tempo_map` 自动迁移）。
    #[serde(default)]
    pub start_beat: Option<f64>,
    /// beat ↔ 素材秒数的 warp 映射；`None` = 尚未迁移的旧工程。
    #[serde(default)]
    pub warp: Option<WarpMap>,
}

const fn default_audio_gain() -> f32 {
    1.0
}

impl AudioClip {
    /// 时间线终点（秒）。
    pub fn end_seconds(&self) -> f64 {
        self.start_seconds + self.duration_seconds
    }

    /// 是否已进入 beat 主时基（M1 warp 生效）。
    pub fn is_warped(&self) -> bool {
        self.start_beat.is_some() && self.warp.is_some()
    }

    /// 素材内秒数总跨度（warp 前的主时基长度）。
    pub fn source_span_seconds(&self) -> f64 {
        self.warp
            .as_ref()
            .map(|w| w.source_span())
            .unwrap_or(self.duration_seconds)
    }

    /// 只更新时间线起点（移动片段）：保留 warp 的 beat/source 跨度，
    /// 不破坏已有的变速比例。
    pub fn sync_start_beat(&mut self, tempo_map: &TempoMap, ppq: u32) {
        let ppq = ppq.max(1) as f64;
        self.start_beat = Some(tempo_map.tick_at_time(self.start_seconds.max(0.0)) / ppq);
    }

    /// 用当前 tempo map 把秒域时间（用户刚编辑过的值）写回 beat 锚点。
    ///
    /// 用于创建 / 裁剪 / 拆分等改变了时长的操作：自动 warp（`warp.auto`）
    /// 会按新的时长重建两端点映射；自定义 marker 只更新起点，保留已有映射
    /// （后续 warp marker UI 会负责细分编辑）。
    pub fn sync_beat_from_seconds(&mut self, tempo_map: &TempoMap, ppq: u32) {
        let ppq = ppq.max(1) as f64;
        let start = self.start_seconds.max(0.0);
        let end = self.end_seconds().max(start);
        let start_beat = tempo_map.tick_at_time(start) / ppq;
        let end_beat = tempo_map.tick_at_time(end) / ppq;
        let beat_span = (end_beat - start_beat).max(f64::EPSILON);
        self.start_beat = Some(start_beat);
        match &self.warp {
            Some(w) if !w.auto => {
                // 自定义 warp：保留 marker，不在这里重塑。
                let _ = w;
            }
            _ => {
                self.warp = Some(WarpMap::identity(
                    beat_span,
                    self.offset_seconds.max(0.0),
                    self.duration_seconds.max(0.0),
                    true,
                ));
            }
        }
    }

    /// 用 beat 锚点 + warp 重新计算秒域时间（tempo 变化后调用）。
    pub fn sync_seconds_from_beat(&mut self, tempo_map: &TempoMap) {
        let (Some(start_beat), Some(warp)) = (self.start_beat, &self.warp) else {
            return;
        };
        let beat_span = warp.beat_span();
        if beat_span <= 0.0 {
            return;
        }
        let ppq = tempo_map.ticks_per_beat.max(1) as f64;
        let start_tick = (start_beat.max(0.0) * ppq).round() as u64;
        let end_tick = ((start_beat.max(0.0) + beat_span) * ppq).round() as u64;
        let start_sec = tempo_map.tick_to_seconds(start_tick);
        let end_sec = tempo_map.tick_to_seconds(end_tick.max(start_tick + 1));
        self.start_seconds = start_sec;
        self.duration_seconds = (end_sec - start_sec).max(0.001);
        if let Some(first) = warp.markers.first() {
            self.offset_seconds = first.sample_seconds;
        }
    }

    /// 播放进度（0..1）→ 素材秒数（warp 生效时按 marker 分段映射）。
    pub fn source_seconds_at_progress(&self, progress: f64, reversed: bool) -> Option<f64> {
        let warp = self.warp.as_ref()?;
        let p = progress.clamp(0.0, 1.0);
        let beat = if reversed {
            warp.beat_span() * (1.0 - p)
        } else {
            warp.beat_span() * p
        };
        Some(warp.source_seconds_at(beat))
    }
}

/// 计算片段的有效淡入/淡出时长（秒）：合并自身参数与同轨重叠片段的自动交叉淡化。
///
/// 自动交叉淡化规则（同轨两两重叠）：
/// - 另一片段在本片段内部结束（`o.end < c.end`）→ 本片段从自身起点淡入到 `o.end`；
/// - 另一片段在本片段内部开始（`o.start > c.start`）→ 本片段从 `o.start` 淡出到自身终点。
///
/// 同起点重叠不交叉（并排叠加）。结果不超过片段时长。
pub fn effective_fades(clips: &[AudioClip], index: usize) -> (f64, f64) {
    let Some(c) = clips.get(index) else {
        return (0.0, 0.0);
    };
    let mut fade_in = c.fade_in_seconds.max(0.0);
    let mut fade_out = c.fade_out_seconds.max(0.0);
    for (j, o) in clips.iter().enumerate() {
        if j == index {
            continue;
        }
        let overlap_start = c.start_seconds.max(o.start_seconds);
        let overlap_end = c.end_seconds().min(o.end_seconds());
        if overlap_end <= overlap_start {
            continue;
        }
        if o.start_seconds > c.start_seconds {
            fade_out = fade_out.max(c.end_seconds() - overlap_start);
        }
        if o.end_seconds() < c.end_seconds() {
            fade_in = fade_in.max(overlap_end - c.start_seconds);
        }
    }
    (
        fade_in.min(c.duration_seconds.max(0.0)),
        fade_out.min(c.duration_seconds.max(0.0)),
    )
}

/// 音频片段在播放进度 `position_seconds` 处的线性淡入淡出增益（0..1）。
///
/// 渲染、波形绘制与手柄拖动共用这一份端点语义（M0 统一实现）。
pub fn clip_fade_gain(
    position_seconds: f64,
    duration_seconds: f64,
    fade_in_seconds: f64,
    fade_out_seconds: f64,
) -> f32 {
    if duration_seconds <= 0.0 {
        return 0.0;
    }
    let p = position_seconds.clamp(0.0, duration_seconds);
    let mut gain = 1.0;
    if fade_in_seconds > 0.0 && p < fade_in_seconds {
        gain *= (p / fade_in_seconds).clamp(0.0, 1.0);
    }
    let remain = duration_seconds - p;
    if fade_out_seconds > 0.0 && remain < fade_out_seconds {
        gain *= (remain / fade_out_seconds).clamp(0.0, 1.0);
    }
    gain as f32
}

/// One MIDI track's complete data.
///
/// Channel/track are held here, not in individual events. NoteEvent is
/// looked up by `(track_idx, key, note.id)`.
///
/// Control events (CC, PitchBend, RPN, NRPN) are unified into
/// `automation_lanes` — one lane per parameter per track. Program Change
/// is stored separately since it is a discrete event, not a continuous
/// automation curve.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrackData {
    pub uuid: String,
    pub name: String,
    /// 音轨颜色（RGBA，0..1）。是 ImageToMidi 颜色事件的来源/去向。
    pub color: [f32; 4],
    /// MIDI port (0..16, displayed as A..P).
    pub port: u8,
    /// MIDI channel (0..16, displayed as 1..16).
    pub channel: u8,
    pub channel_prefix: Option<u8>,
    pub muted: bool,
    /// 音轨种类（旧存档无此字段，默认 Midi）。
    #[serde(default)]
    pub kind: TrackKind,
    /// 音频通道号（0 起，UI 显示 1 起）。仅音频轨有意义；
    /// 与 MIDI/乐器通道均无关，是音频混音条的路由命名空间。
    /// 多条音频轨共享同一音频通道 = 共享同一条混音 strip/insert 链。
    #[serde(default)]
    pub audio_channel: Option<u16>,
    /// 该轨独立 LC 的稳定 ID。`None` = 使用 Rack/源通道共享的 LC。
    /// 只有 Rack 输出模式为 PerTrack 的内置音源轨才会有值。
    #[serde(default)]
    pub lc: Option<yinhe_types::LogicalChannelId>,
    /// 方案 C 的音频目标。旧工程为 None，加载时由
    /// `effective_audio_target` 从 `lc` / `audio_channel` 推导。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_target: Option<TrackAudioTarget>,
    /// 文件夹嵌套深度（0 = 根层）。Folder 轨本身也占一层。
    #[serde(default)]
    pub folder_depth: u8,
    /// 文件夹是否折叠（仅 Folder 轨有意义）。
    #[serde(default)]
    pub collapsed: bool,
    /// 音频片段（仅音频轨有意义），按 start_seconds 排序由编辑命令维护。
    #[serde(default)]
    pub audio_clips: Vec<AudioClip>,
    /// MIDI Clip v1：该轨的命名时间区间，按 start_tick 排序且互不重叠。
    #[serde(default)]
    pub clips: Vec<Clip>,

    /// Notes are stored in `YinModel.notes` (by-key store).
    /// This field is only used during parsing and is moved out
    /// by `YinModel::load_track_notes`. At runtime it is empty.
    pub notes: Vec<NoteEvent>,
    /// Unified automation lanes: CC, PitchBend, RPN, NRPN.
    /// Each lane is a sorted list of (tick, value) events.
    pub automation_lanes: Vec<yinhe_types::AutomationLane>,
    /// Program Change events (discrete, not automation).
    pub program_change: Vec<PcEvent>,
    /// 歌词事件（MIDI Meta FF 05）。SMF 标准中歌词是 per-track 的。
    #[serde(default)]
    pub lyrics: Vec<yinhe_types::LyricsEvent>,
    /// 和弦事件（非 SMF 标准，用 Text meta 存储）。per-track。
    #[serde(default)]
    pub chord: Vec<yinhe_types::ChordEvent>,
    /// 稀疏同 tick 秩序记录（仅偏离默认规范的 tick 有值；不逐音符记序号）。
    /// 不随 TrackData 的通用 serde 序列化；`.yin` 用可选第 9 段持久化。
    #[serde(skip)]
    pub tick_orders: Vec<crate::tick_order::TickOrder>,
    /// 原始 SMF MTrk 序号（0 起；仅经 MIDI 导入/追加导入的源轨有值，合成新建轨为 None）。
    /// 用于恢复源轨布局与把全局指挥事件写回源轨 0，不改变轨内事件事实。
    #[serde(default)]
    pub source_index: Option<u16>,
    /// 原始 SMF End of Track tick（用于空轨轨尾保真；None = 由事件末尾决定）。
    #[serde(default)]
    pub source_end_tick: Option<u32>,
}

/// 解析跨轨移动的落点：跳过不能承载该内容的轨道（Folder/Master/错误种类）。
///
/// `source` 是事件当前所在轨，`delta` 是用户拖动的轨偏移。先按 `source+delta`
/// 钳制到合法范围；若落点不允许，则沿拖动方向继续找第一个允许的轨道；
/// 到边界后反向找最近允许轨（等价于夹到第一个/最后一个合法轨）。
/// 全工程没有可承载轨道时返回 `None`。
pub fn resolve_track_content(
    tracks: &[std::sync::Arc<TrackData>],
    source: usize,
    delta: i32,
    content: TrackContent,
) -> Option<usize> {
    resolve_index(tracks.len(), source, delta, |i| tracks[i].can_hold(content))
}

/// [`resolve_track_content`] 的布尔表版本：批量移动前预计算权限，避免
/// 每个音符都查 `TrackKind`。
pub fn resolve_capable_track(capable: &[bool], source: usize, delta: i32) -> Option<usize> {
    resolve_index(capable.len(), source, delta, |i| capable[i])
}

fn resolve_index(
    len: usize,
    source: usize,
    delta: i32,
    capable: impl Fn(usize) -> bool,
) -> Option<usize> {
    if len == 0 {
        return None;
    }
    if delta == 0 {
        return (source < len && capable(source)).then_some(source);
    }
    let raw = (source as i32 + delta).clamp(0, len as i32 - 1);
    let step = delta.signum();
    let mut t = raw;
    loop {
        if t >= 0 && (t as usize) < len && capable(t as usize) {
            return Some(t as usize);
        }
        t += step;
        if t < 0 || t as usize >= len {
            break;
        }
    }
    // 方向尽头没有合法轨：反向找最近合法轨（夹到边界）。
    let mut t = raw - step;
    while t >= 0 && (t as usize) < len {
        if capable(t as usize) {
            return Some(t as usize);
        }
        t -= step;
    }
    None
}

/// 方案 C 的轨道音频目标。
///
/// 共享 MIDI 通道 = AP，每轨 LC/音频轨 = OwnLc；直接进 Master 的
/// DirectMaster 已删除（无存量工程）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackAudioTarget {
    /// Track 自己的 LC；`rack` 为 None 表示音频轨（没有乐器）。
    ///
    /// `rack` 是**配置**归属：同一 MIDI 通道的多条 OwnLc 轨共享同一个
    /// `RackParams`（插件配置一份）；音频引擎运行时仍按每条轨的 home LC
    /// 各建一个插件实例（`Document::instrument_hosts`）。要支持同通道
    /// 不同轨装不同插件，需要给 RackId 增加按轨分配区间。
    OwnLc {
        lc: LogicalChannelId,
        rack: Option<RackId>,
    },
    /// 链接到 AP 编组：MIDI 进共享 Rack，音频走 AP 通道。
    Ap { ap: ApGroupId },
}

impl TrackData {
    /// 该轨是否允许承载某类内容（权限唯一入口）。
    pub fn can_hold(&self, content: TrackContent) -> bool {
        self.kind.allows(content)
    }

    /// 该轨是否允许承载某个自动化目标。
    ///
    /// Master / Folder 不承载轨道 automation；通道自动化属于 MixerNode
    /// 自己的 automation，不再寄宿 Master。
    pub fn allows_automation_target(&self, _target: &AutomationTarget) -> bool {
        self.can_hold(TrackContent::Automation)
    }

    pub fn new(port: u8, channel: u8) -> Self {
        Self {
            uuid: uuid::Uuid::new_v4().to_string(),
            name: String::new(),
            color: DEFAULT_TRACK_COLOR,
            port,
            channel,
            channel_prefix: None,
            muted: false,
            kind: TrackKind::Midi,
            folder_depth: 0,
            collapsed: false,
            audio_channel: None,
            lc: None,
            audio_target: None,
            audio_clips: Vec::new(),
            clips: Vec::new(),
            notes: Vec::new(),
            automation_lanes: Vec::new(),
            program_change: Vec::new(),
            lyrics: Vec::new(),
            chord: Vec::new(),
            tick_orders: Vec::new(),
            source_index: None,
            source_end_tick: None,
        }
    }

    /// 该轨在指定 tick 的稀疏秩序记录。
    pub fn tick_order_at(&self, tick: u32) -> Option<&crate::tick_order::TickOrder> {
        crate::tick_order::tick_order_at(&self.tick_orders, tick)
    }

    /// Global channel = port * 16 + channel (0..255).
    pub fn global_channel(&self) -> u8 {
        (self.port & 0x0F) << 4 | (self.channel & 0x0F)
    }

    /// 方案 C 的音频目标：从旧的 `lc` / `audio_channel` / MIDI 通道推导。
    ///
    /// 迁移期映射：
    /// - 有 `lc` 的 MIDI 轨 -> `OwnLc`（Rack 暂指向当前 MIDI 通道的 Rack）；
    /// - 无 `lc` 的共享 MIDI 轨 -> `Ap`（AP id 暂等于 MIDI 通道）；
    /// - 音频轨 -> `OwnLc`（audio LC = 256 + audio_channel）；
    /// - Folder / Master -> None。
    pub fn effective_audio_target(&self) -> Option<TrackAudioTarget> {
        if let Some(target) = self.audio_target {
            return Some(target);
        }
        match self.kind {
            TrackKind::Midi => {
                if let Some(lc) = self.lc {
                    Some(TrackAudioTarget::OwnLc {
                        lc,
                        rack: Some(RackId::new(u16::from(self.global_channel()))),
                    })
                } else {
                    Some(TrackAudioTarget::Ap {
                        ap: ApGroupId::new(u16::from(self.global_channel())),
                    })
                }
            }
            TrackKind::Audio => self.audio_channel.map(|ch| TrackAudioTarget::OwnLc {
                lc: LogicalChannelId(ch),
                rack: None,
            }),
            TrackKind::Folder | TrackKind::Master => None,
        }
    }

    /// 写入 C 目标，并同步旧的 `lc` 字段，保证引擎/UI 迁移期一致。
    pub fn set_audio_target(&mut self, target: TrackAudioTarget) {
        if self.kind == TrackKind::Midi {
            self.lc = match target {
                TrackAudioTarget::OwnLc { lc, .. } => Some(lc),
                TrackAudioTarget::Ap { .. } => None,
            };
        }
        self.audio_target = Some(target);
    }

    /// 引擎实际使用的 MIDI 通道 = 端口/通道。
    pub fn midi_target_channel(&self) -> Option<u8> {
        (self.kind == TrackKind::Midi).then(|| self.global_channel())
    }

    /// 引擎实际的音频通道。音频轨未显式分配时归入 0（与混音台一致），
    /// 不返回 `None`，避免「模型里有这条轨、混音台却没有」的幽灵状态。
    pub fn audio_target_channel(&self) -> Option<u16> {
        (self.kind == TrackKind::Audio).then(|| self.audio_channel.unwrap_or(0))
    }
}

// =========================================================
//  Project metadata
// =========================================================

/// 工程内音乐人引用（有序；第一项为主音乐人）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistRef {
    /// 全局音乐人档案 id（可空；空 = 仅手填名字）。
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// 角色（如 "main" / "feat."），空 = 未指定。
    #[serde(default)]
    pub role: String,
    /// 个人网站/主页（可多条，仅文本，不嵌入头像）。
    #[serde(default)]
    pub websites: Vec<String>,
    /// 个人介绍（仅文本）。
    #[serde(default)]
    pub bio: String,
}

/// 工程最终封面（仅一张；`.yin` 独立段存储）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CoverArt {
    pub mime: String,
    pub data: Arc<Vec<u8>>,
    /// 列表/库视图用的小图；可为空。
    pub thumb: Arc<Vec<u8>>,
}

/// 歌曲元数据（可编辑文本字段 + 编号 + 音乐人列表）。
///
/// 与 `ProjectMeta` 同步；单独成结构体用于工程设置对话框一次性比较/提交，
/// 避免为每个字段各建一个 undo action。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SongInfo {
    pub name: String,
    /// 兼容字段：MIDI Copyright / 单字段导出取首位艺术家。
    pub artist: String,
    pub description: String,
    pub album: String,
    pub album_artist: String,
    pub genre: String,
    pub year: String,
    pub track_no: u16,
    pub disc_no: u16,
    /// 兼容字段：单字段音频标签取合并后的艺术家文本。
    pub copyright: String,
    /// 唯一来源：艺术家 / 音乐人 / 版权统一为有序列表。
    pub artists: Vec<ArtistRef>,
}

/// 单字段格式（音频标签、MIDI 兼容字段）使用的合并文本。
fn join_artist_names(artists: &[ArtistRef]) -> String {
    artists
        .iter()
        .map(|a| a.name.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" / ")
}

impl SongInfo {
    pub fn from_meta(meta: &ProjectMeta) -> Self {
        // 艺术家 / 音乐人 / 版权统一为一组：旧工程的 artist 与 copyright
        // 都迁移成独立艺术家框，保存后只剩 artists 作为唯一来源。
        let mut artists = meta.artists.clone();
        let effective = join_artist_names(&artists);
        for legacy in [&meta.artist, &meta.copyright] {
            let name = legacy.trim();
            if name.is_empty()
                || artists.iter().any(|a| a.name.trim() == name)
                || (!effective.is_empty() && name == effective)
            {
                continue;
            }
            artists.push(ArtistRef {
                id: String::new(),
                name: name.to_string(),
                role: String::new(),
                websites: Vec::new(),
                bio: String::new(),
            });
        }
        let copyright = if artists.is_empty() {
            meta.copyright.clone()
        } else {
            join_artist_names(&artists)
        };
        Self {
            name: meta.name.clone(),
            artist: meta.artist.clone(),
            description: meta.description.clone(),
            album: meta.album.clone(),
            album_artist: meta.album_artist.clone(),
            genre: meta.genre.clone(),
            year: meta.year.clone(),
            track_no: meta.track_no,
            disc_no: meta.disc_no,
            copyright,
            artists,
        }
    }

    /// 导出标签用的音乐人文本：优先有序列表，列表为空回退旧 `artist`。
    pub fn effective_artist(&self) -> String {
        if self.artists.is_empty() {
            return self.artist.clone();
        }
        join_artist_names(&self.artists)
    }

    pub fn apply_to(&self, meta: &mut ProjectMeta) {
        meta.name.clone_from(&self.name);
        // artist / copyright 是兼容字段：artist 取首位，copyright 取合并文本，
        // 因为 MIDI 和音频标签都只有一个字段可写。
        meta.artist = self
            .artists
            .iter()
            .find(|a| !a.name.trim().is_empty())
            .map(|a| a.name.trim().to_string())
            .unwrap_or_else(|| self.artist.clone());
        meta.description.clone_from(&self.description);
        meta.album.clone_from(&self.album);
        meta.album_artist.clone_from(&self.album_artist);
        meta.genre.clone_from(&self.genre);
        meta.year.clone_from(&self.year);
        meta.track_no = self.track_no;
        meta.disc_no = self.disc_no;
        meta.copyright = if self.artists.is_empty() {
            self.copyright.clone()
        } else {
            self.effective_artist()
        };
        meta.artists.clone_from(&self.artists);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectMeta {
    pub name: String,
    /// 兼容字段：由 `artists` 首位同步。
    pub artist: String,
    pub description: String,
    pub ppq: u32,
    pub compression_level: i32,
    /// 本工程默认 BPM：conductor 没有原生 Tempo 事件时的回退值
    /// （原生事件优先级更高，可以完全代替它）。
    #[serde(default = "default_project_bpm")]
    pub default_bpm: f32,
    /// 本工程默认拍号 `(分子, 分母的 2 次幂)`，如 4/4 = `(4, 2)`：
    /// conductor 没有原生拍号事件时的回退值（原生事件优先级更高）。
    #[serde(default = "default_project_time_sig")]
    pub default_time_sig: (u8, u8),

    // ── 歌曲信息（旧存档缺失时为空/0）──
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub album_artist: String,
    #[serde(default)]
    pub genre: String,
    /// 发行年份/日期文本（保持字符串，兼容 "2026"、"2026-11"）。
    #[serde(default)]
    pub year: String,
    /// 音轨号（0 = 未设置）。
    #[serde(default)]
    pub track_no: u16,
    /// 碟号（0 = 未设置）。
    #[serde(default)]
    pub disc_no: u16,
    #[serde(default)]
    pub copyright: String,
    /// 工程音乐人列表（有序；第一项为主音乐人）。
    #[serde(default)]
    pub artists: Vec<ArtistRef>,
    /// 累计前台工作时间（秒）；只在保存时落盘，不计入 undo。
    #[serde(default)]
    pub work_time_secs: u64,
    /// 歌词语言（KAR `@L` 等识别而来；空 = 未设置/未识别）。
    #[serde(default)]
    pub language: String,
}

fn default_project_bpm() -> f32 {
    120.0
}

fn default_project_time_sig() -> (u8, u8) {
    (4, 2)
}

impl Default for ProjectMeta {
    fn default() -> Self {
        Self {
            name: String::new(),
            artist: String::new(),
            description: String::new(),
            ppq: 480,
            compression_level: 3,
            default_bpm: default_project_bpm(),
            default_time_sig: default_project_time_sig(),
            album: String::new(),
            album_artist: String::new(),
            genre: String::new(),
            year: String::new(),
            track_no: 0,
            disc_no: 0,
            copyright: String::new(),
            artists: Vec::new(),
            work_time_secs: 0,
            language: String::new(),
        }
    }
}

// =========================================================
//  YinModel
// =========================================================

/// The single source of truth for a Yinhe project.
///
/// All note data lives in the `notes` array (by key, sorted by start_tick).
/// `TrackData` no longer stores notes — they are accessed via `notes[key]`
/// and filtered by `note.track` when per-track iteration is needed.
///
/// Tracks are held in `Arc<TrackData>` for cheap clone-on-write editing
/// (C1 mode). The conductor is also Arc to avoid copying it when only
/// a track changes. tempo_map is derived from conductor.
/// 通道级默认乐器：没有 MIDI PC 时生效的全局 PC。
/// 同一 MIDI 通道的所有音轨共享；任一 PC 事件都会覆盖它。
///
/// 三个分量对应 MIDI 的 Bank Select + Program Change 三元组：
/// 很多 SF2/SFZ 音色库用 bank 区分同一 program 的不同音色，
/// 因此 bank 的 MSB / LSB 必须能独立设置，不能绑在 program 下拉上。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelInstrument {
    /// Bank Select MSB（CC0，0..=127）。
    #[serde(default)]
    pub bank_msb: u8,
    /// Bank Select LSB（CC32，0..=127）。
    #[serde(default)]
    pub bank_lsb: u8,
    /// Program / Preset（0..=127）。
    pub program: u8,
    /// 鼓通道：GM percussion（bank 128 语义），由合成器的 PercussionMode 声明。
    ///
    /// 独立成字段而不是复用 `bank_msb == 128`：bank 是音色库维度，
    /// 鼓是通道模式，二者混在一起会让「用 bank 128 的非鼓音色」无法表达。
    #[serde(default)]
    pub is_drum: bool,
}

impl ChannelInstrument {
    /// 旧工程的兼容读法：历史上鼓通道用 `bank_msb == 128` 表示。
    ///
    /// 加载 mapping 时调用一次即可迁移到显式 `is_drum`，
    /// 迁移后 `bank_msb` 归 0（鼓组不占用真实 bank 号）。
    pub fn normalize_legacy_bank(&mut self) {
        if self.bank_msb >= 128 {
            self.is_drum = true;
            self.bank_msb = 0;
        }
    }
}

#[derive(Clone, Debug)]
pub struct YinModel {
    pub conductor: Arc<ConductorData>,
    pub tracks: Vec<Arc<TrackData>>,
    pub tempo_map: Arc<TempoMap>,
    /// 是否临时禁用 Tempo 自动化（AR 自动化圆点）。不持久化：
    /// 禁用时 `build_tempo_map` 忽略 `conductor.tempo.events`，回退 `meta.default_bpm`。
    pub tempo_automation_muted: bool,
    pub meta: ProjectMeta,

    /// 每个源 MIDI 通道（A01..P16，0..256）的默认乐器。
    /// None = 不覆盖，按 MIDI 内 PC / program 0。
    pub channel_instruments: Vec<Option<ChannelInstrument>>,

    /// 每个源 MIDI 通道的默认鼓组属性：`None` = 跟随设备/时间线，
    /// `Some(true)` = 显式默认鼓组，`Some(false)` = 显式默认旋律。
    /// 与 `channel_instruments[ch].is_drum` 分离：清除鼓覆盖不删除默认 Bank/PC。
    /// 空 Vec 视为旧工程，读取时从 `channel_instruments` 的 `is_drum` 迁移。
    pub channel_drum_defaults: Vec<Option<bool>>,

    /// 内置音源的可调参数（按全局通道 0..256）。默认 = 不改变音色库。
    /// 持久化在 `mapping.json`（自描述 JSON），不进 data 段的 postcard。
    pub synth_params: Vec<yinhe_types::SynthParams>,

    /// Single authoritative note store: `notes[key]` = all notes at that key,
    /// sorted by start_tick (chunked, 65536 notes/chunk). Each note carries
    /// its track index and全局唯一 id。
    /// Compatible with `yinhe_types::NoteSource`.
    pub notes: Box<[Arc<NoteBucket>; KEY_COUNT]>,
    pub note_count: u32,
    pub tick_length: u64,
    /// Per-track note count cache (avoids scanning KEY_COUNT buckets for stats).
    pub track_note_count: Vec<u32>,
    /// Per-track audible note count (velocity > 1). `> 0` means the track
    /// has at least one audible note. Replaces the old `track_has_audio_cache: Vec<bool>`.
    pub track_audible_count: Vec<u32>,

    /// Dirty bucket tracking: `dirty_keys[k]` is true when bucket k has been
    /// modified and needs incremental stats. Buckets are kept sorted by the
    /// write paths themselves (`rebuild_dirty` no longer sorts). Use
    /// `mark_dirty()` to set, `rebuild_dirty()` to clear. Public for struct
    /// construction via `..Default::default()`.
    pub dirty_keys: [bool; KEY_COUNT],

    /// `dirty_stats_keys[k]` 表示桶 k 的轨道统计（`bucket_track_stats[k]`）需要
    /// 在 `rebuild_dirty()` 中重扫整桶重建。`mark_dirty()` 同时置位；局部编辑
    /// 已用增量统计维护时调用 [`YinModel::mark_dirty_track_stats_current`]
    /// 只标 `dirty_keys` 并推进 revision，此处保持 false，避免局部编辑重扫整桶。
    /// 总是与 `dirty_keys` 同批清除。
    pub dirty_stats_keys: [bool; KEY_COUNT],

    /// Per-key note revision counter. Bumped every time `mark_dirty(k)` is
    /// called, **not** cleared by `rebuild_dirty()`. Consumers (e.g. GPU cull
    /// buffer upload) compare these to detect which keys need incremental
    /// re-upload without rescanning all KEY_COUNT buckets.
    pub note_revisions: [u64; KEY_COUNT],

    /// Per-bucket note count cache for O(D) incremental stats in `rebuild_dirty()`.
    /// Updated by `rebuild()`, `load_track_notes()`, and `rebuild_dirty()`.
    pub bucket_note_count: [u32; KEY_COUNT],

    /// Per-bucket per-track (total, audible) counts. Sparse: each bucket
    /// only stores tracks that actually have notes in it. Enables
    /// O(dirty bucket size) incremental `track_note_count` /
    /// `track_audible_count` updates in `rebuild_dirty()` instead of
    /// rescanning all KEY_COUNT buckets.
    pub bucket_track_stats: [HashMap<u16, (u32, u32)>; KEY_COUNT],

    /// 全局音符 id 发号器（下一个待分配的 id）。
    /// 0 保留为"未分配"哨兵，实际 id 从 1 开始。
    /// 编辑时调 `try_alloc_note_id()` / `alloc_note_id()`，加载时由 `load_track_notes` 统一分配。
    pub next_note_id: u32,
    /// 全局 Clip id 发号器（0 保留哨兵，实际从 1 开始）。
    pub next_clip_id: u32,

    /// 工程内嵌音频素材表（去重：一个素材可被多个片段引用）。
    /// `Arc` 共享，编辑模型时不做字节深拷贝。
    pub audio_sources: Vec<Arc<AudioSource>>,
    /// 原始 SysEx 事件列表（稀疏按 `(tick, track)` 有序；不占用逐音符字段，
    /// 持久化在 `.yin` 可选第 8 段）。
    pub sysex_events: Vec<crate::SysexEvent>,
    /// 全局 SysEx 事件 id 发号器（0 保留为未分配，实际从 1 开始；id 不落盘）。
    pub next_sysex_id: u32,
    /// 全局音频片段 id 发号器（0 保留为哨兵，实际从 1 开始）。
    pub next_audio_clip_id: u32,

    /// 全局自动化事件 id 发号器（0 保留为哨兵，实际从 1 开始）。
    /// 编辑时调 `alloc_automation_id()`，加载后由
    /// [`YinModel::renumber_automation_ids`] 统一分配（id 不落盘）。
    pub next_automation_id: u32,

    /// 永久 MIRINAE 区域对象（按独立 RegionId 索引）。
    /// 未栅格化时它是权威几何数据；普通 Note 结构不增加区域字段。
    pub regions: BTreeMap<RegionId, MirinaeRegion>,
    /// 全局 MIRINAE 区域 id 发号器（0 保留哨兵，实际从 1 开始）。
    pub next_region_id: u32,
    /// 区域几何/属性变更计数（统计与消费方失效用）。
    pub region_revision: u64,
    /// 区域派生内容按 key 的版本：区域统计同步时推进受影响 key，普通编辑不动。
    pub region_revisions: [u64; KEY_COUNT],
    /// 上次同步区域统计时对应的 `region_revision`。
    pub region_stats_revision: u64,
    /// 当前含区域生成音符的 key 集合（统计同步时维护，不物化音符）。
    pub region_active_keys: [bool; KEY_COUNT],
    /// 所有区域生成音符的最大 end_tick（无区域时为 0）。
    pub region_max_end_tick: u32,
    /// 所有区域生成的音符数量（分析统计，不计入权威 `note_count`）。
    pub region_note_count: u32,
    /// 加载时区域段存在但无法解析的原因；非空时禁止保存覆盖原工程。
    pub mirinae_load_error: Option<String>,
    /// 诊断/基准用：最近一次 `rebuild_dirty` 重扫轨道统计的音符数。
    /// 增量维护统计的局部编辑应为 0，用它做算法工作量回归断言。
    #[doc(hidden)]
    pub stats_rescan_notes: u64,
}

impl Default for YinModel {
    fn default() -> Self {
        Self {
            conductor: Arc::new(ConductorData::default()),
            tracks: Vec::new(),
            tempo_map: Arc::new(TempoMap::default()),
            tempo_automation_muted: false,
            meta: ProjectMeta::default(),
            channel_instruments: vec![None; yinhe_types::MIDI_CHANNEL_COUNT],
            channel_drum_defaults: Vec::new(),
            synth_params: vec![
                yinhe_types::SynthParams::default();
                yinhe_types::MIDI_CHANNEL_COUNT
            ],
            notes: Box::new(core::array::from_fn(|_| Arc::new(NoteBucket::default()))),
            note_count: 0,
            tick_length: 0,
            track_note_count: Vec::new(),
            track_audible_count: Vec::new(),
            dirty_keys: [false; KEY_COUNT],
            dirty_stats_keys: [false; KEY_COUNT],
            note_revisions: [0; KEY_COUNT],
            bucket_note_count: [0; KEY_COUNT],
            bucket_track_stats: core::array::from_fn(|_| HashMap::new()),
            next_note_id: 1,
            next_clip_id: 1,
            audio_sources: Vec::new(),
            sysex_events: Vec::new(),
            next_sysex_id: 1,
            next_audio_clip_id: 1,
            next_automation_id: 1,
            regions: BTreeMap::new(),
            next_region_id: 1,
            region_revision: 0,
            region_revisions: [0; KEY_COUNT],
            region_stats_revision: 0,
            region_active_keys: [false; KEY_COUNT],
            region_max_end_tick: 0,
            region_note_count: 0,
            mirinae_load_error: None,
            stats_rescan_notes: 0,
        }
    }
}

impl YinModel {
    /// 新建一个空工程：Conductor 轨（120 BPM + 4/4 拍号）+ 16 条 Track 1..Track 16 轨道。
    ///
    /// 工厂方法封装了 `Document::empty()` 之前内联构造的样板代码，
    /// 避免 document.rs 直接操作 YinModel 内部字段。
    /// 调用者拿到模型后自行决定是否 `rebuild()`（首次构造不需要，
    /// 因为没有音符；但 `Document::empty()` 仍会调用以初始化 tempo_map）。
    pub fn new_empty_with_16_tracks() -> Self {
        // 新工程不写原生 Tempo/拍号事件：走 `ProjectMeta` 的默认值
        // （120 BPM + 4/4），原生事件优先级更高，用户插入事件即覆盖。
        let conductor = Arc::new(ConductorData::default());

        let mut tracks: Vec<Arc<TrackData>> = Vec::with_capacity(17);
        let mut t = TrackData::new(0, 0);
        t.name = "Master".to_string();
        t.kind = TrackKind::Master;
        tracks.push(Arc::new(t));
        for ch in 0..16u8 {
            let mut t = TrackData::new(0, ch);
            // 轨道号 = 在 tracks 中的位置（Conductor 占 0 号，音轨从 1 号开始）。
            // 不按通道命名：通道经常被改，轨道号相对固定。
            t.name = format!("Track {}", tracks.len());
            tracks.push(Arc::new(t));
        }

        // A10（1-based 第 10 通道，索引 9）默认是鼓通道。用显式 `is_drum`
        // 表示鼓，不占用 bank 号。任一 MIDI PC 仍可覆盖。
        let mut channel_instruments = vec![None; yinhe_types::MIDI_CHANNEL_COUNT];
        channel_instruments[9] = Some(ChannelInstrument {
            bank_msb: 0,
            bank_lsb: 0,
            program: 0,
            is_drum: true,
        });

        Self {
            conductor,
            tracks,
            channel_instruments,
            ..Default::default()
        }
    }

    /// 通道默认鼓属性（None=跟随设备；旧模型无新字段时回退 `is_drum`）。
    pub fn channel_drum_default(&self, channel: usize) -> Option<bool> {
        if let Some(slot) = self.channel_drum_defaults.get(channel) {
            return *slot;
        }
        self.channel_instruments
            .get(channel)
            .and_then(|o| o.map(|i| i.is_drum))
    }

    /// 将旧工程的鼓默认从 `channel_instruments.is_drum` 迁移到 256 项显式表。
    pub fn ensure_channel_drum_defaults(&mut self) {
        if self.channel_drum_defaults.len() == yinhe_types::MIDI_CHANNEL_COUNT {
            return;
        }
        let old = std::mem::take(&mut self.channel_drum_defaults);
        let mut v = vec![None; yinhe_types::MIDI_CHANNEL_COUNT];
        for (ch, slot) in v.iter_mut().enumerate() {
            *slot = old.get(ch).copied().flatten().or_else(|| {
                self.channel_instruments
                    .get(ch)
                    .and_then(|o| o.map(|i| i.is_drum))
            });
        }
        self.channel_drum_defaults = v;
    }

    /// 全局通道的内置音源参数（越界 = 默认值）。
    pub fn synth_params_at(&self, channel: usize) -> yinhe_types::SynthParams {
        self.synth_params.get(channel).copied().unwrap_or_default()
    }

    /// 可变的全局通道参数；通道越界时自动扩展。
    pub fn synth_params_mut(&mut self, channel: usize) -> &mut yinhe_types::SynthParams {
        if channel >= self.synth_params.len() {
            self.synth_params
                .resize(channel + 1, yinhe_types::SynthParams::default());
        }
        &mut self.synth_params[channel]
    }

    /// Build TempoMap from conductor.tempo / conductor.time_sig.
    ///
    /// 没有原生事件时用 `meta.default_bpm` / `meta.default_time_sig` 兜底
    /// （原生事件优先级更高）。
    pub(crate) fn build_tempo_map(&self) -> TempoMap {
        let ppq = self.meta.ppq;
        let default_mpq = mpq_from_bpm(self.meta.default_bpm);
        let tick_length = self.tick_length;

        // 禁用 Tempo 自动化时忽略全部 tempo 事件，回退默认 BPM。
        // 排序 + 同 tick 去重（保留最后一个，与 MIDI 导入一致）。
        let mut sorted: Vec<(u32, f32)> = if self.tempo_automation_muted {
            Vec::new()
        } else {
            self.conductor
                .tempo
                .events
                .iter()
                .map(|e| (e.tick, e.value))
                .collect()
        };
        sorted.sort_by_key(|e| e.0);
        let mut tempo_events: Vec<(u32, f32)> = Vec::with_capacity(sorted.len());
        for e in sorted {
            if tempo_events.last().is_some_and(|prev| prev.0 == e.0) {
                tempo_events.pop();
            }
            tempo_events.push(e);
        }

        // 0 BPM = 剪切点：从第一个 0 直接跳到下一个有效 BPM（连续 0 继续跳），
        // 没有有效 BPM 则跳到曲末。`[start, end)` 区间不播放。
        let max_tick = u32::try_from(tick_length).unwrap_or(u32::MAX);
        let mut skip_ranges: Vec<(u32, u32)> = Vec::new();
        let mut i = 0;
        while i < tempo_events.len() {
            if tempo_events[i].1 > 0.0 {
                i += 1;
                continue;
            }
            let start = tempo_events[i].0;
            let mut j = i;
            while j < tempo_events.len() && tempo_events[j].1 <= 0.0 {
                j += 1;
            }
            let end = if j < tempo_events.len() {
                tempo_events[j].0
            } else {
                max_tick
            };
            if end > start {
                skip_ranges.push((start, end));
            }
            i = j;
        }

        // 有效 tempo 段：0 BPM 只作为剪切标记，不产生速度段。
        let mut segments: Vec<TempoSegment> = Vec::new();
        if tempo_events.first().is_none_or(|e| e.0 != 0) {
            segments.push(TempoSegment {
                start_tick: 0,
                start_time: 0.0,
                micros_per_quarter: default_mpq,
            });
        }
        for &(tick, bpm) in &tempo_events {
            if bpm > 0.0 {
                segments.push(TempoSegment {
                    start_tick: tick,
                    start_time: 0.0,
                    micros_per_quarter: mpq_from_bpm(bpm),
                });
            }
        }
        if segments.is_empty() {
            segments.push(TempoSegment {
                start_tick: 0,
                start_time: 0.0,
                micros_per_quarter: default_mpq,
            });
        }

        // 每个剪切段插入一个 mpq=0 的“跳转段”：tick→时间在区间内保持常量；
        // `recompute_tempo_start_times` 会让后续段的 start_time 与跳转点相同。
        for &(start, end) in &skip_ranges {
            let pos = segments.partition_point(|s| s.start_tick <= start);
            segments.insert(
                pos,
                TempoSegment {
                    start_tick: start,
                    start_time: 0.0,
                    micros_per_quarter: 0,
                },
            );
            // 末尾剪切没有下一个 BPM：补一个曲末段，让 tick_at_time 在跳转点
            // 直接返回曲末（否则播放头会停在剪切起点）。
            if end == max_tick && !tempo_events.iter().any(|&(t, bpm)| t == end && bpm > 0.0) {
                let mpq = segments
                    .iter()
                    .rev()
                    .find(|s| s.micros_per_quarter > 0)
                    .map_or(default_mpq, |s| s.micros_per_quarter);
                let pos_end = segments.partition_point(|s| s.start_tick <= end);
                segments.insert(
                    pos_end,
                    TempoSegment {
                        start_tick: end,
                        start_time: 0.0,
                        micros_per_quarter: mpq,
                    },
                );
            }
        }
        recompute_tempo_start_times(&mut segments, ppq);

        // 剪切段在原始时间轴上的秒区间（音频片段用）：跳转点时间 + 被剪
        // tick 在剪切前速度下的时长。
        let mut skip_time_ranges: Vec<(f64, f64)> = Vec::with_capacity(skip_ranges.len());
        for &(start, end) in &skip_ranges {
            let jump_time = segments
                .iter()
                .rev()
                .find(|s| s.start_tick == start && s.micros_per_quarter == 0)
                .map_or(0.0, |s| s.start_time);
            let prev_mpq = segments
                .iter()
                .rev()
                .find(|s| s.start_tick <= start && s.micros_per_quarter > 0)
                .map_or(default_mpq, |s| s.micros_per_quarter);
            let dur = crate::ticks_to_seconds((end - start) as u64, ppq, prev_mpq);
            skip_time_ranges.push((jump_time, jump_time + dur));
        }

        let mut ts_events = self.conductor.time_sig.clone();
        ts_events.sort_by_key(|e| e.tick);

        let time_sig_default = ts_events
            .first()
            .map(|e| (e.numerator, e.denominator))
            .unwrap_or(self.meta.default_time_sig);

        TempoMap {
            ticks_per_beat: ppq,
            tempo_segments: segments,
            time_sig_events: ts_events,
            time_sig_default,
            tick_length,
            skip_ranges,
            skip_time_ranges,
        }
    }

    /// Only rebuild `tempo_map` from `conductor.tempo` / `conductor.time_sig`.
    ///
    /// Use after editing Tempo automation events when notes are untouched.
    /// O(tempo_events + time_sig_events), typically < 100 events — near-instant
    /// even for 100M-note projects. Cheaper than `rebuild()` / `rebuild_dirty()`
    /// which also rescan note buckets.
    pub fn rebuild_tempo_map(&mut self) {
        self.tempo_map = Arc::new(self.build_tempo_map());
        self.sync_audio_clip_seconds();
    }

    /// 用户编辑了音频片段的秒域**时长**（裁剪/拆分/新建）后，按当前 tempo
    /// map 重建 beat 锚点。移动请用 [`Self::sync_audio_clip_starts`]。
    pub fn sync_audio_clip_beats(&mut self) {
        if self.tracks.iter().all(|t| t.audio_clips.is_empty()) {
            return;
        }
        let tempo_map = Arc::clone(&self.tempo_map);
        let ppq = self.meta.ppq.max(1);
        for track in &mut self.tracks {
            if track.audio_clips.is_empty() {
                continue;
            }
            let track = Arc::make_mut(track);
            for clip in &mut track.audio_clips {
                // 已 warp 的片段不在这里重算：它们的时长编辑由具体操作
                // 单独同步，避免把变速比例重置成 1:1。
                if !clip.is_warped() {
                    clip.sync_beat_from_seconds(&tempo_map, ppq);
                }
            }
        }
    }

    /// 只同步起点（移动/复制）：保留每个片段已有的 warp 跨度。
    pub fn sync_audio_clip_starts(&mut self) {
        if self.tracks.iter().all(|t| t.audio_clips.is_empty()) {
            return;
        }
        let tempo_map = Arc::clone(&self.tempo_map);
        let ppq = self.meta.ppq.max(1);
        for track in &mut self.tracks {
            if track.audio_clips.is_empty() {
                continue;
            }
            let track = Arc::make_mut(track);
            for clip in &mut track.audio_clips {
                clip.sync_start_beat(&tempo_map, ppq);
            }
        }
    }

    /// tempo 变化后：beat 主时基 → 秒域。旧工程（未迁移）在这里补上 beat
    /// 锚点，之后就会跟随速度变化。
    fn sync_audio_clip_seconds(&mut self) {
        if self.tracks.iter().all(|t| t.audio_clips.is_empty()) {
            return;
        }
        let tempo_map = Arc::clone(&self.tempo_map);
        let ppq = self.meta.ppq.max(1);
        for track in &mut self.tracks {
            if track.audio_clips.is_empty() {
                continue;
            }
            let track = Arc::make_mut(track);
            for clip in &mut track.audio_clips {
                if clip.is_warped() {
                    clip.sync_seconds_from_beat(&tempo_map);
                } else {
                    // 旧工程：按当前速度锚定一次，之后跟随 tempo 变化。
                    clip.sync_beat_from_seconds(&tempo_map, ppq);
                }
            }
        }
    }

    /// 应用轨号重映射：`remap[旧轨号] = 新轨号`，`u16::MAX` = 删除该轨音符；
    /// 越界旧轨号同样按删除处理（不 panic）。
    ///
    /// 一趟 `retain_mut` 同时完成删除与重编号（track 不是排序键，桶仍有序）。
    /// 与 `mark_dirty` 模式一致：不自动 rebuild，调用方随后调用
    /// [`YinModel::rebuild`] 重建统计与 revision。
    pub fn apply_track_remap(&mut self, remap: &[u16]) {
        // 恒等重映射（末尾追加新轨等）无需遍历任何音符。
        if remap.iter().enumerate().all(|(i, &new)| i as u16 == new) {
            return;
        }
        for bucket in self.notes.iter_mut() {
            let bucket = Arc::make_mut(bucket);
            bucket.retain_mut(|n| match remap.get(n.track as usize) {
                Some(&new) if new != u16::MAX => {
                    n.track = new;
                    true
                }
                _ => false,
            });
        }
        self.remap_region_tracks(remap);
        let _ = self.remap_sysex_tracks(remap);
    }

    /// 让 SysEx 事件的轨号跟随轨道结构变化；被删轨事件返回供 undo 恢复。
    fn remap_sysex_tracks(&mut self, remap: &[u16]) -> Vec<crate::SysexEvent> {
        let events = std::mem::take(&mut self.sysex_events);
        let mut kept = Vec::with_capacity(events.len());
        let mut deleted = Vec::new();
        let mut changed = false;
        for mut ev in events {
            match remap.get(usize::from(ev.track)) {
                Some(&new) if new != u16::MAX => {
                    if ev.track != new {
                        ev.track = new;
                        changed = true;
                    }
                    kept.push(ev);
                }
                _ => {
                    deleted.push(ev);
                    changed = true;
                }
            }
        }
        if changed {
            kept.sort_by_key(|e| (e.tick, e.track, e.id));
        }
        self.sysex_events = kept;
        deleted
    }

    /// 让永久区域与普通音符共用同一份轨道重映射；被删轨上的区域随轨删除并返回。
    fn remap_region_tracks(&mut self, remap: &[u16]) -> Vec<MirinaeRegion> {
        let mut changed = false;
        let mut removed_ids = Vec::new();
        for region in self.regions.values_mut() {
            match remap.get(region.track as usize) {
                Some(&new) if new != u16::MAX => {
                    if region.track != new {
                        region.track = new;
                        changed = true;
                    }
                }
                _ => removed_ids.push(region.id),
            }
        }
        let mut deleted = Vec::with_capacity(removed_ids.len());
        for id in removed_ids {
            if let Some(region) = self.regions.remove(&id) {
                deleted.push(region);
                changed = true;
            }
        }
        if changed {
            self.bump_region_revision();
        }
        deleted
    }

    /// 一趟完成轨号重映射并收集被删除的音符（含 key），供 undo 恢复。
    ///
    /// 语义与 [`YinModel::apply_track_remap`] 相同，但额外返回 `(Note, key)`；
    /// 调用方仍需自行重建统计（推荐 [`YinModel::rebuild_stats_only`]，
    /// remap 不破坏桶内排序，无需全量 sort）。
    pub fn apply_track_remap_collect(
        &mut self,
        remap: &[u16],
    ) -> (
        Vec<(yinhe_types::Note, u8)>,
        Vec<MirinaeRegion>,
        Vec<crate::SysexEvent>,
    ) {
        let mut deleted = Vec::new();
        if remap.iter().enumerate().all(|(i, &new)| i as u16 == new) {
            return (deleted, Vec::new(), Vec::new());
        }
        for (key, bucket) in self.notes.iter_mut().enumerate() {
            let bucket = Arc::make_mut(bucket);
            bucket.retain_mut(|n| match remap.get(n.track as usize) {
                Some(&new) if new != u16::MAX => {
                    n.track = new;
                    true
                }
                _ => {
                    deleted.push((*n, key as u8));
                    false
                }
            });
        }
        let deleted_regions = self.remap_region_tracks(remap);
        let deleted_sysex = self.remap_sysex_tracks(remap);
        (deleted, deleted_regions, deleted_sysex)
    }

    /// 轨道结构变化后，把每条 automation lane 的 `track` 字段同步为所属轨道
    /// 的当前下标。`lane.track` 用于 AR 自动化曲线取色；插入/删除/移动轨道后
    /// 若不更新，曲线会沿用旧下标对应的颜色。
    pub fn sync_automation_lane_tracks(&mut self) {
        for (i, track) in self.tracks.iter_mut().enumerate() {
            let track = Arc::make_mut(track);
            for lane in &mut track.automation_lanes {
                lane.track = i as u16;
            }
        }
    }

    /// 头部是否为 conductor 轨。优先看显式角色标记（`TrackKind::Master`），
    /// 旧存档无标记时回退到启发式（0 号位无音符、无自动化 lane、无 program
    /// change）。空模型返回 false。
    pub fn has_conductor_track(&self) -> bool {
        if self
            .tracks
            .first()
            .is_some_and(|t| t.kind == TrackKind::Master)
        {
            return true;
        }
        !self.tracks.is_empty()
            && self.track_note_count.first().copied().unwrap_or(0) == 0
            && self
                .tracks
                .first()
                .is_some_and(|t| t.automation_lanes.is_empty() && t.program_change.is_empty())
    }

    /// 确保头部有 Master 轨（同时承载全局事件与音频总输出）：无则在 0 号位
    /// 插入「Master」，并把所有音符与自动化 lane 的轨号 +1（幂等；空模型
    /// 也会插入，Master 是强制唯一轨）。已有 Master（含旧存档的启发式判定）
    /// 则补齐 `TrackKind::Master` 角色标记。
    ///
    /// 返回是否真的插入了（调用方据此决定是否 `rebuild`；与
    /// [`YinModel::apply_track_remap`] 一致不自动 rebuild）。
    pub fn ensure_conductor_track(&mut self) -> bool {
        if self.tracks.is_empty() {
            let mut master = TrackData::new(0, 0);
            master.name = "Master".to_string();
            master.kind = TrackKind::Master;
            self.tracks.push(Arc::new(master));
            return true;
        }
        if self.has_conductor_track() {
            // 已在 0 号位（旧存档无显式标记）：补齐角色；旧默认名统一为 Master。
            let track = Arc::make_mut(&mut self.tracks[0]);
            track.kind = TrackKind::Master;
            if track.name == "Conductor" {
                track.name = "Master".to_string();
            }
            return false;
        }
        let mut conductor = TrackData::new(0, 0);
        conductor.name = "Master".to_string();
        conductor.kind = TrackKind::Master;
        for bucket in self.notes.iter_mut() {
            for n in Arc::make_mut(bucket).iter_mut() {
                n.track += 1;
            }
        }
        for track in self.tracks.iter_mut() {
            let track = Arc::make_mut(track);
            for lane in track.automation_lanes.iter_mut() {
                lane.track += 1;
            }
        }
        self.tracks.insert(0, Arc::new(conductor));
        true
    }

    /// 规整文件夹深度：非法深度钳到当前允许的层级（旧工程/手工编辑防御）。
    /// Master 永远在根层；Folder 的下一层允许其子轨。
    pub fn normalize_folder_structure(&mut self) {
        let mut allowed = 0u8;
        for track in self.tracks.iter_mut() {
            let track = Arc::make_mut(track);
            if track.kind == TrackKind::Master {
                track.folder_depth = 0;
                track.collapsed = false;
                allowed = 0;
                continue;
            }
            let depth = track.folder_depth.min(allowed);
            track.folder_depth = depth;
            if track.kind == TrackKind::Folder {
                allowed = depth.saturating_add(1);
            } else {
                allowed = depth;
            }
        }
    }

    /// 清理非法轨道内容（加载/结构变更后调用）。
    ///
    /// 权限唯一规则见 [`TrackKind::capabilities`]：Folder 什么都不承载，
    /// Master 只承载全局事件/自动化；非音频轨不承载音频片段，非 MIDI 轨
    /// 不承载 MIDI Clip。历史上误拖入 Folder 的音符/自动化会在这里被清除。
    pub fn sanitize_track_content(&mut self) -> bool {
        let mut changed = false;
        let forbidden: Vec<bool> = self
            .tracks
            .iter()
            .map(|t| !t.can_hold(TrackContent::Notes))
            .collect();
        let has_stray_notes = forbidden
            .iter()
            .enumerate()
            .any(|(i, &f)| f && self.track_note_count.get(i).copied().unwrap_or(0) > 0);
        if has_stray_notes {
            for key in 0..KEY_COUNT {
                let bucket = &mut self.notes[key];
                if bucket
                    .iter()
                    .any(|n| forbidden.get(n.track as usize).copied().unwrap_or(false))
                {
                    Arc::make_mut(bucket)
                        .retain(|n| !forbidden.get(n.track as usize).copied().unwrap_or(false));
                    changed = true;
                }
            }
        }
        for track in &mut self.tracks {
            let track = Arc::make_mut(track);
            let caps = track.kind.capabilities();
            if !caps.audio_clips && !track.audio_clips.is_empty() {
                track.audio_clips.clear();
                changed = true;
            }
            if !caps.notes && !track.clips.is_empty() {
                track.clips.clear();
                changed = true;
            }
            if track.kind == TrackKind::Folder {
                if !track.automation_lanes.is_empty() {
                    track.automation_lanes.clear();
                    changed = true;
                }
                if !track.program_change.is_empty() {
                    track.program_change.clear();
                    changed = true;
                }
                if !track.lyrics.is_empty() {
                    track.lyrics.clear();
                    changed = true;
                }
                if !track.chord.is_empty() {
                    track.chord.clear();
                    changed = true;
                }
            }
            // Master 不承载轨道 automation；混音自动化挂在 MixerNode 上。
            if track.kind == TrackKind::Master && !track.automation_lanes.is_empty() {
                track.automation_lanes.clear();
                changed = true;
            }
        }
        if changed {
            self.rebuild();
        }
        changed
    }

    /// 当前折叠状态下，每条轨是否应在 AR 中显示。
    pub fn folder_visible_mask(&self) -> Vec<bool> {
        let mut visible = vec![true; self.tracks.len()];
        let mut stack: Vec<(u8, bool)> = Vec::new();
        for (i, track) in self.tracks.iter().enumerate() {
            let depth = track.folder_depth;
            while let Some(&(d, _)) = stack.last() {
                if d >= depth {
                    stack.pop();
                } else {
                    break;
                }
            }
            visible[i] = stack.iter().all(|(_, collapsed)| !*collapsed);
            if track.kind == TrackKind::Folder {
                stack.push((depth, track.collapsed));
            }
        }
        visible
    }

    /// Folder 的子树结束下标（不含）。非 Folder 返回 `idx + 1`。
    pub fn subtree_end(&self, idx: usize) -> usize {
        let Some(track) = self.tracks.get(idx) else {
            return idx;
        };
        if track.kind != TrackKind::Folder {
            return idx + 1;
        }
        let depth = track.folder_depth;
        let mut end = idx + 1;
        while end < self.tracks.len() && self.tracks[end].folder_depth > depth {
            end += 1;
        }
        end
    }

    /// Iterate all notes belonging to a specific track.
    ///
    /// Scans all KEY_COUNT key buckets and yields notes where `note.track == track_idx`.
    /// O(N) in total notes. For statistics use `track_note_count[track_idx]`.
    pub fn notes_for_track(&self, track_idx: u16) -> impl Iterator<Item = &yinhe_types::Note> {
        self.notes
            .iter()
            .flat_map(move |bucket| bucket.iter().filter(move |n| n.track == track_idx))
    }

    /// Check if a track has any audible notes (velocity > 1).
    pub fn track_has_audio(&self, track_idx: u16) -> bool {
        self.track_audible_count
            .get(track_idx as usize)
            .copied()
            .unwrap_or(0)
            > 0
    }

    /// 分配一个新的音频片段 id。
    pub fn alloc_audio_clip_id(&mut self) -> u32 {
        let id = self.next_audio_clip_id.max(1);
        self.next_audio_clip_id = id.wrapping_add(1);
        id
    }

    /// 分配一个新的自动化事件 id。
    pub fn alloc_automation_id(&mut self) -> u32 {
        let id = self.next_automation_id.max(1);
        self.next_automation_id = id.wrapping_add(1);
        id
    }

    /// 分配一个新的 MIRINAE 区域 id；耗尽时返回 None（禁止回绕）。
    pub fn alloc_region_id(&mut self) -> Option<RegionId> {
        let id = self.next_region_id.max(1);
        let next = id.checked_add(1)?;
        self.next_region_id = next;
        Some(RegionId(id))
    }

    pub fn region(&self, id: RegionId) -> Option<&MirinaeRegion> {
        self.regions.get(&id)
    }

    pub fn region_mut(&mut self, id: RegionId) -> Option<&mut MirinaeRegion> {
        self.regions.get_mut(&id)
    }

    pub fn insert_region(&mut self, region: MirinaeRegion) -> bool {
        if region.id == RegionId::UNASSIGNED || self.regions.contains_key(&region.id) {
            return false;
        }
        if region.id.0 >= self.next_region_id {
            self.next_region_id = region.id.0.saturating_add(1).max(1);
        }
        self.regions.insert(region.id, region);
        true
    }

    pub fn remove_region(&mut self, id: RegionId) -> Option<MirinaeRegion> {
        self.regions.remove(&id)
    }

    pub fn regions_in_track(&self, track: u16) -> impl Iterator<Item = &MirinaeRegion> {
        self.regions
            .values()
            .filter(move |region| region.track == track)
    }

    /// 加载/撤销后按现有区域最大 id 推进发号器；只前进不回退，
    /// 避免撤销删除后重用已经分配过的 id。
    pub fn sync_next_region_id(&mut self) {
        let max = self.regions.keys().map(|id| id.0).max().unwrap_or(0);
        self.next_region_id = self.next_region_id.max(max.saturating_add(1)).max(1);
    }

    /// 标记区域集合/几何变化，使统计在下一次同步时刷新。
    ///
    /// 不物化任何区域音符；实际按窗口生成由渲染/播放/导出消费方按需完成。
    pub fn bump_region_revision(&mut self) {
        self.region_revision = self.region_revision.wrapping_add(1);
    }

    /// 该 key 当前是否有区域生成音符（不物化音符）。
    pub fn has_region_notes(&self, key: u8) -> bool {
        self.region_active_keys
            .get(key as usize)
            .copied()
            .unwrap_or(false)
            || (self.region_revision != self.region_stats_revision
                && self.regions.values().any(|region| {
                    region.may_touch_key(key) && region.generated_note_count(self.meta.ppq, key) > 0
                }))
    }

    /// 视图中的音符总数（原始音符 + 区域展开结果）。
    pub fn view_note_count(&self) -> u64 {
        u64::from(self.note_count).saturating_add(u64::from(self.region_note_count))
    }

    /// 含区域结果的工程有效 tick 长度。
    pub fn view_tick_length(&self) -> u64 {
        self.tick_length.max(u64::from(self.region_max_end_tick))
    }

    /// 同步区域统计：不生成音符，只更新总数量、最大结束 tick、有效 key 与
    /// 受影响 key 的版本号。
    ///
    /// 区域几何/属性变化、加载或 ppq 缩放后调用；普通音符编辑不触碰它。
    pub fn rebuild_region_stats(&mut self) {
        let ppq = self.meta.ppq;
        let old_keys = self.region_active_keys;
        let mut keys = [false; KEY_COUNT];
        let mut max_end = 0u32;
        let mut count = 0u64;
        for region in self.regions.values() {
            let (region_count, region_max_end, active_keys) = region.generated_stats(ppq);
            count = count.saturating_add(region_count);
            max_end = max_end.max(region_max_end);
            for key in active_keys {
                if let Some(slot) = keys.get_mut(key as usize) {
                    *slot = true;
                }
            }
        }
        // 区域派生内容变化必须推进对应 key 的 note_revisions：GPU 上传计划
        // 与 LOD 缓存都按它判断脏 key；否则区域移动/删除后仍显示旧内容。
        for key in 0..KEY_COUNT {
            if old_keys[key] || keys[key] {
                self.note_revisions[key] = self.note_revisions[key].wrapping_add(1);
                self.region_revisions[key] = self.region_revisions[key].wrapping_add(1);
            }
        }
        self.region_active_keys = keys;
        self.region_max_end_tick = max_end;
        self.region_note_count = count.min(u64::from(u32::MAX)) as u32;
        self.region_stats_revision = self.region_revision;
    }

    /// 按视口/查询窗口增量生成区域音符（不重建全量派生桶）。
    ///
    /// 返回 `(track, RegionNote)`，只包含与 tick 窗口相交且轨道可见的区域；
    /// 高密度网格下供预览/局部查询按需展开，语义与 `generated_notes` 完全一致。
    pub fn region_notes_in_window(
        &self,
        tick_lo: u32,
        tick_hi: u32,
        key_lo: u8,
        key_hi: u8,
        track_visible: &[bool],
    ) -> Vec<(u16, yinhe_types::RegionNote)> {
        if tick_lo >= tick_hi || key_lo > key_hi {
            return Vec::new();
        }
        let ppq = self.meta.ppq;
        let mut out = Vec::new();
        for region in self.regions.values() {
            if !track_visible
                .get(region.track as usize)
                .copied()
                .unwrap_or(true)
            {
                continue;
            }
            if !region.may_touch_key_range(key_lo, key_hi) {
                continue;
            }
            for note in region.generated_notes_in_window(ppq, key_lo, key_hi, tick_lo, tick_hi) {
                out.push((region.track, note));
            }
        }
        out
    }

    /// 增量同步区域统计：区域几何变更时刷新；普通音符编辑不触碰它。
    pub fn sync_region_stats(&mut self) {
        if self.region_revision != self.region_stats_revision {
            self.rebuild_region_stats();
        }
    }

    /// 为缺少 id 或重复 id 的 SysEx 事件补齐身份，并推进发号器。
    /// 保持现有事件顺序不变（排序由调用方/解析器负责）。
    pub fn ensure_sysex_ids(&mut self) {
        let mut events = std::mem::take(&mut self.sysex_events);
        self.assign_sysex_ids(&mut events);
        self.sysex_events = events;
    }

    /// 给事件列表分配/保留会话内唯一 id（同 tick 同内容重复事件也各有 id）。
    /// 0 与重复 id 按当前发号器重分配，其余保留原 id。
    pub fn assign_sysex_ids(&mut self, events: &mut [crate::SysexEvent]) {
        let mut next = self.next_sysex_id.max(1);
        let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
        for ev in events {
            if ev.id == 0 || !seen.insert(ev.id) {
                while next == 0 || seen.contains(&next) {
                    next = next.wrapping_add(1).max(1);
                }
                ev.id = next;
                seen.insert(ev.id);
                next = next.wrapping_add(1).max(1);
            } else if ev.id >= next {
                next = ev.id.wrapping_add(1).max(1);
            }
        }
        self.next_sysex_id = next;
    }

    /// 加载后统一为自动化事件发号（conductor tempo + 每轨每条 lane）。
    ///
    /// id 不落盘（见 `AutomationEvent::id` 注释），旧 `.yin`/MIDI 导入的事件
    /// id 均为 0；加载完成时调用本方法分配会话内唯一 id。
    /// 顺带把同 tick 重复事件去重（保留首个），维持"同一 lane 内 tick 唯一"
    /// 不变量（否则按 tick 定位的编辑/undo 会歧义）。
    pub fn renumber_automation_ids(&mut self) {
        let mut next = 1u32;
        let mut assign = |lane: &mut yinhe_types::AutomationLane| {
            // 同一 lane 同 tick 只保留最后到达的事件（MIDI 后写覆盖）。
            if !lane.events.is_sorted_by_key(|e| e.tick) {
                lane.events.sort_by_key(|e| e.tick);
            }
            lane.events.reverse();
            lane.events.dedup_by_key(|e| e.tick);
            lane.events.reverse();
            for evt in &mut lane.events {
                evt.id = next;
                next = next.wrapping_add(1);
            }
        };
        assign(&mut Arc::make_mut(&mut self.conductor).tempo);
        for track in &mut self.tracks {
            let track = Arc::make_mut(track);
            for lane in &mut track.automation_lanes {
                assign(lane);
            }
        }
        self.next_automation_id = next.max(1);
    }

    /// 与 [`Self::renumber_automation_ids`] 相同地排序并分配 id，但**不删除**
    /// 同一 lane 同 tick 的重复事件（CLI 原始 MIDI→工程→MIDI 往返保真用）。
    ///
    /// 稳定排序保留同 tick 原始到达顺序；供明确需要保留原始 CC 事件流的路径调用。
    pub fn renumber_automation_ids_keep_duplicates(&mut self) {
        let mut next = 1u32;
        let mut assign = |lane: &mut yinhe_types::AutomationLane| {
            if !lane.events.is_sorted_by_key(|e| e.tick) {
                lane.events.sort_by_key(|e| e.tick);
            }
            for evt in &mut lane.events {
                evt.id = next;
                next = next.wrapping_add(1);
            }
        };
        assign(&mut Arc::make_mut(&mut self.conductor).tempo);
        for track in &mut self.tracks {
            let track = Arc::make_mut(track);
            for lane in &mut track.automation_lanes {
                assign(lane);
            }
        }
        self.next_automation_id = next.max(1);
    }

    /// `.yin` v10 → v11：把旧工程的内置 `ChannelInstrument` 参数 lane
    /// （Pitch Bend / RPN 0,1,2 / 内置 CC）收敛为原生 MIDI target，并把旧
    /// RPN0（半音 0..127 归一化）重新编码为 14-bit 原始值；重复 target
    /// 的 lane 合并，后续 `renumber_automation_ids` 负责同 tick 后写覆盖。
    pub fn migrate_v10_automation_targets(&mut self) {
        for track in &mut self.tracks {
            let track = Arc::make_mut(track);
            let lanes = std::mem::take(&mut track.automation_lanes);
            let mut out: Vec<yinhe_types::AutomationLane> = Vec::with_capacity(lanes.len());
            for mut lane in lanes {
                yinhe_types::automation::migrate_v10_automation_target(
                    &mut lane.target,
                    &mut lane.events,
                );
                if let Some(existing) = out.iter_mut().find(|l| l.target == lane.target) {
                    existing.events.extend(lane.events);
                    existing.events.sort_by_key(|e| e.tick);
                } else {
                    out.push(lane);
                }
            }
            track.automation_lanes = out;
        }
    }

    /// 按 uuid 查找音频素材。
    pub fn audio_source(&self, uuid: &str) -> Option<&Arc<AudioSource>> {
        self.audio_sources.iter().find(|s| s.uuid == uuid)
    }

    /// 所有音频片段的时间线末尾（秒）。无音频时 0。
    pub fn audio_end_seconds(&self) -> f64 {
        self.tracks
            .iter()
            .flat_map(|t| t.audio_clips.iter())
            .map(|c| c.end_seconds())
            .fold(0.0, f64::max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_stats::NoteLoader;
    use yinhe_types::{AutomationEvent, Note, SegmentShape};

    fn note(start: u32, end: u32, key: u8) -> NoteEvent {
        NoteEvent {
            id: 0,
            start_tick: start,
            end_tick: end,
            key,
            velocity: 100,
        }
    }

    fn clip(id: u32, start: f64, dur: f64, fade_in: f64, fade_out: f64) -> AudioClip {
        AudioClip {
            id,
            source: "s".into(),
            start_seconds: start,
            offset_seconds: 0.0,
            duration_seconds: dur,
            gain: 1.0,
            fade_in_seconds: fade_in,
            fade_out_seconds: fade_out,
            reversed: false,
            start_beat: None,
            warp: None,
        }
    }

    #[test]
    fn crossfade_overlap_computes_effective_fades() {
        // A [0,4) 与 B [3,5) 重叠 [3,4)：A 在重叠区淡出 1s，B 从 3s 处淡入到 4s（1s）。
        let clips = vec![clip(1, 0.0, 4.0, 0.0, 0.0), clip(2, 3.0, 2.0, 0.0, 0.0)];
        assert_eq!(effective_fades(&clips, 0), (0.0, 1.0));
        assert_eq!(effective_fades(&clips, 1), (1.0, 0.0));
        // 自身淡入淡出更大时保留自身。
        let clips = vec![clip(1, 0.0, 4.0, 2.0, 2.0)];
        assert_eq!(effective_fades(&clips, 0), (2.0, 2.0));
        // 不重叠：保持自身（0）。
        let clips = vec![clip(1, 0.0, 2.0, 0.0, 0.0), clip(2, 3.0, 2.0, 0.0, 0.0)];
        assert_eq!(effective_fades(&clips, 0), (0.0, 0.0));
        assert_eq!(effective_fades(&clips, 1), (0.0, 0.0));
        // 完全包含：外片段获得淡入（到内片段尾）+ 淡出（从内片段头到自身尾）。
        let clips = vec![clip(1, 0.0, 10.0, 0.0, 0.0), clip(2, 3.0, 2.0, 0.0, 0.0)];
        let (fi, fo) = effective_fades(&clips, 0);
        assert!((fi - 5.0).abs() < 1e-9, "fi={fi}");
        assert!((fo - 7.0).abs() < 1e-9, "fo={fo}");
    }

    #[test]
    fn empty_model_rebuild() {
        let mut m = YinModel::default();
        m.rebuild();
        assert_eq!(m.note_count, 0);
        assert_eq!(m.tick_length, 0);
        assert!(m.notes.iter().all(|v| v.is_empty()));
    }

    #[test]
    fn load_track_notes_assigns_and_preserves_ids() {
        // id=0 自动发号；非 0（旧 .yin）保留原 id 并推进发号器到 max+1
        let mut n0 = note(0, 480, 60);
        n0.id = 0;
        let mut n1 = note(480, 960, 60);
        n1.id = 42;
        let mut n2 = note(960, 1440, 64);
        n2.id = 7;
        let per_track = vec![vec![n0, n1, n2]];
        let mut m = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        m.load_track_notes(per_track);

        // id=0 的从 1 开始分配，不与已保留 id 冲突
        assert_eq!(m.notes[60][0].id, 1);
        assert_eq!(m.notes[60][1].id, 42);
        assert_eq!(m.notes[64][0].id, 7);
        assert_eq!(m.next_note_id, 43, "发号器应推进到 max+1");
    }

    /// remap_track_stats：纯重排时轨道级/桶级统计按 remap 搬移（零音符遍历）。
    #[test]
    fn remap_track_stats_moves_track_counts() {
        let mut m = YinModel {
            tracks: vec![
                Arc::new(TrackData::new(0, 0)),
                Arc::new(TrackData::new(0, 1)),
                Arc::new(TrackData::new(0, 2)),
            ],
            ..Default::default()
        };
        m.load_track_notes(vec![
            vec![note(0, 100, 60), note(200, 300, 60)],
            vec![note(0, 100, 61)],
            vec![note(0, 100, 60)],
        ]);
        m.rebuild();
        assert_eq!(m.track_note_count, vec![2, 1, 1]);
        assert_eq!(m.tick_length, 300);

        // 旧 0→新 1、旧 1→新 2、旧 2→新 0
        let remap = [1u16, 2, 0];
        m.apply_track_remap(&remap);
        m.remap_track_stats(&remap);

        assert_eq!(m.track_note_count, vec![1, 2, 1], "统计应随轨号搬移");
        assert_eq!(m.track_audible_count, vec![1, 2, 1]);
        assert_eq!(m.note_count, 4, "音符总数不变");
        assert_eq!(m.tick_length, 300, "tick_length 不变");
        assert_eq!(m.bucket_note_count[60], 3, "桶计数不变");
        assert_eq!(m.bucket_track_stats[60].get(&1), Some(&(2, 2)));
        assert_eq!(m.bucket_track_stats[60].get(&0), Some(&(1, 1)));
        assert_eq!(m.bucket_track_stats[61].get(&2), Some(&(1, 1)));
        assert_eq!(m.bucket_track_stats[61].get(&1), None, "旧键应消失");
    }

    /// remap_track_stats：中间插入新轨时，新轨槽位统计为 0（max 新轨号 + 1）。
    #[test]
    fn remap_track_stats_insert_leaves_new_slot_empty() {
        let mut m = YinModel {
            tracks: vec![
                Arc::new(TrackData::new(0, 0)),
                Arc::new(TrackData::new(0, 1)),
            ],
            ..Default::default()
        };
        m.load_track_notes(vec![vec![note(0, 100, 60)], vec![note(0, 100, 61)]]);
        m.rebuild();

        // 在 idx 1 插入新轨：旧 0→0、旧 1→2
        m.tracks.insert(1, Arc::new(TrackData::new(0, 2)));
        let remap = [0u16, 2];
        m.apply_track_remap(&remap);
        m.remap_track_stats(&remap);

        assert_eq!(m.track_note_count, vec![1, 0, 1], "新轨槽位为 0");
        assert_eq!(m.bucket_track_stats[60].get(&0), Some(&(1, 1)));
        assert_eq!(m.bucket_track_stats[61].get(&2), Some(&(1, 1)));
        assert_eq!(m.bucket_track_stats[61].get(&1), None);
    }

    /// push_empty_track_stats：末尾追加空轨槽位（旧统计不变）。
    #[test]
    fn push_empty_track_stats_appends_zero_slots() {
        let mut m = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        m.load_track_notes(vec![vec![note(0, 100, 60)]]);
        m.rebuild();
        assert_eq!(m.track_note_count, vec![1]);

        m.tracks.push(Arc::new(TrackData::new(0, 1)));
        m.tracks.push(Arc::new(TrackData::new(0, 2)));
        m.push_empty_track_stats(2);

        assert_eq!(m.track_note_count, vec![1, 0, 0]);
        assert_eq!(m.track_audible_count, vec![1, 0, 0]);
        assert_eq!(m.note_count, 1);
        assert_eq!(m.tick_length, 100);
    }

    /// apply_track_remap：恒等 remap 是 no-op（不触碰音符）。
    #[test]
    fn apply_track_remap_identity_is_noop() {
        let mut m = YinModel {
            tracks: vec![
                Arc::new(TrackData::new(0, 0)),
                Arc::new(TrackData::new(0, 1)),
            ],
            ..Default::default()
        };
        m.load_track_notes(vec![vec![note(0, 100, 60)], vec![note(0, 100, 61)]]);
        m.rebuild();
        let before_ids: Vec<u32> = m.notes[60].iter().map(|n| n.id).collect();

        m.apply_track_remap(&[0, 1]);

        assert_eq!(m.notes[60][0].track, 0);
        assert_eq!(m.notes[61][0].track, 1);
        let after_ids: Vec<u32> = m.notes[60].iter().map(|n| n.id).collect();
        assert_eq!(before_ids, after_ids);
    }

    /// apply_track_remap：删除轨（u16::MAX）与重编号一趟完成，越界按删除。
    #[test]
    fn apply_track_remap_deletes_and_shifts() {
        let mut m = YinModel {
            tracks: vec![
                Arc::new(TrackData::new(0, 0)),
                Arc::new(TrackData::new(0, 1)),
                Arc::new(TrackData::new(0, 2)),
            ],
            ..Default::default()
        };
        m.load_track_notes(vec![
            vec![note(0, 480, 60)],
            vec![note(0, 480, 62)],
            vec![note(0, 480, 64)],
        ]);
        m.rebuild();
        // 删 track0，track1→0，track2→1。
        m.apply_track_remap(&[u16::MAX, 0, 1]);
        m.rebuild();
        assert_eq!(m.notes[60].len(), 0, "被删轨的音符应移除");
        assert_eq!(m.notes[62][0].track, 0);
        assert_eq!(m.notes[64][0].track, 1);
        assert_eq!(m.track_note_count, vec![1, 1, 0]);
        assert!(m.notes.iter().all(|b| b.is_sorted()));
    }

    /// ensure_conductor_track：非 conductor 头部 → 插入并全轨号 +1；幂等。
    #[test]
    fn ensure_conductor_track_inserts_and_shifts() {
        let mut m = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        m.load_track_notes(vec![vec![note(0, 480, 60)]]);
        m.rebuild();
        assert!(!m.has_conductor_track(), "头部有音符 → 不是 conductor");
        assert!(m.ensure_conductor_track());
        m.rebuild();
        assert!(m.has_conductor_track());
        assert_eq!(m.tracks.len(), 2);
        assert_eq!(m.tracks[0].name, "Master");
        assert_eq!(m.notes[60][0].track, 1, "原音符轨号 +1");
        assert!(!m.ensure_conductor_track(), "幂等：已有 conductor 不再插入");

        let mut empty = YinModel::default();
        assert!(empty.ensure_conductor_track(), "空模型也必须插入 Master");
        assert_eq!(empty.tracks.len(), 1);
        assert_eq!(empty.tracks[0].kind, TrackKind::Master);
    }

    /// Master 角色：旧存档（头部 Midi 但空）加载时补齐为 `TrackKind::Master`；
    /// 一旦标记，身份不再依赖内容（即使混入音符仍是 conductor）。
    #[test]
    fn conductor_role_is_marked_and_survives_notes() {
        // 新建工程：conductor 自带 Master。
        let fresh = YinModel::new_empty_with_16_tracks();
        assert_eq!(fresh.tracks[0].kind, TrackKind::Master);

        // 旧存档：头部是 Midi 但为空 → 启发式识别，并补齐 Master 标记。
        let mut legacy = YinModel {
            tracks: vec![
                Arc::new(TrackData::new(0, 0)),
                Arc::new(TrackData::new(0, 1)),
            ],
            ..Default::default()
        };
        legacy.rebuild();
        assert!(legacy.has_conductor_track(), "旧存档启发式识别 conductor");
        assert!(!legacy.ensure_conductor_track(), "已有 conductor 不再插入");
        assert_eq!(
            legacy.tracks[0].kind,
            TrackKind::Master,
            "应补齐 Master 角色标记"
        );

        // 一旦标记 Master：即使 0 号轨混入音符，身份也不丢。
        let mut polluted = YinModel::new_empty_with_16_tracks();
        polluted.load_track_notes(vec![vec![note(0, 0, 60)]]);
        polluted.rebuild();
        assert!(
            polluted.has_conductor_track(),
            "Master 身份不依赖内容，混入音符仍是 conductor"
        );
    }

    #[test]
    fn note_loader_fills_buckets_and_assigns_ids() {
        // 流式加载路径（.yin v9）：逐音符喂 NoteLoader；
        // id=0 重新分配，非 0 保留。
        let mut counts = [0u32; KEY_COUNT];
        counts[0] = 1;
        counts[1] = 2;
        let mut loader = NoteLoader::new(2, 1, counts);
        loader.feed(0, 1, 0, 480, 100, 0);
        loader.feed(1, 0, 960, 1440, 90, 9);
        loader.feed(1, 1, 960, 1920, 80, 0);

        let mut m = YinModel {
            tracks: vec![
                Arc::new(TrackData::new(0, 0)),
                Arc::new(TrackData::new(0, 1)),
            ],
            ..Default::default()
        };
        loader.finish(&mut m);

        assert_eq!(m.note_count, 3);
        assert_eq!(m.notes[0][0].track, 1);
        assert_eq!(m.notes[0][0].start_tick, 0);
        assert_eq!(m.notes[1].len(), 2);
        assert_eq!(m.notes[1][0].track, 0);
        assert_eq!(m.notes[1][1].track, 1);
        // id=0 的从 1 开始分配，不与已保留的 id=9 冲突
        let mut ids: Vec<u32> = m
            .notes
            .iter()
            .flat_map(|b| b.iter().map(|n| n.id))
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![1, 2, 9]);
        assert_eq!(m.track_note_count[1], 2);
        assert_eq!(m.next_note_id, 10);
    }

    #[test]
    fn rebuild_counts_and_buckets_notes() {
        let per_track = vec![vec![
            note(0, 480, 60),
            note(480, 960, 64),
            note(960, 1920, 60),
        ]];
        let mut m = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        m.load_track_notes(per_track);
        m.rebuild();
        assert_eq!(m.note_count, 3);
        assert_eq!(m.tick_length, 1920);
        assert_eq!(m.notes[60].len(), 2);
        assert_eq!(m.notes[64].len(), 1);
        assert_eq!(m.notes[60][0].start_tick, 0);
        assert_eq!(m.notes[60][1].start_tick, 960);
    }

    #[test]
    fn rebuild_sorts_per_key() {
        // Insert notes out-of-order; cache should be sorted by start_tick.
        let per_track = vec![vec![note(960, 1920, 60), note(0, 480, 60)]];
        let mut m = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        m.load_track_notes(per_track);
        m.rebuild();
        assert_eq!(m.notes[60][0].start_tick, 0);
        assert_eq!(m.notes[60][1].start_tick, 960);
    }

    #[test]
    fn rebuild_builds_tempo_map_with_default_when_no_tempo() {
        let mut m = YinModel::default();
        m.rebuild();
        // Default tempo segment at tick 0 with 120 BPM.
        assert_eq!(m.tempo_map.tempo_segments.len(), 1);
        assert!((m.tempo_map.tempo_segments[0].start_time - 0.0).abs() < 1e-9);
    }

    #[test]
    fn rebuild_builds_tempo_map_from_conductor() {
        let mut conductor = ConductorData::default();
        conductor.tempo.events.push(yinhe_types::AutomationEvent {
            id: 0,
            tick: 0,
            value: 120.0,
            shape: yinhe_types::SegmentShape::Step,
        });
        conductor.tempo.events.push(yinhe_types::AutomationEvent {
            id: 0,
            tick: 1920,
            value: 60.0,
            shape: yinhe_types::SegmentShape::Step,
        });

        let mut m = YinModel {
            conductor: Arc::new(conductor),
            ..Default::default()
        };
        m.rebuild();
        assert_eq!(m.tempo_map.tempo_segments.len(), 2);
        // Second segment at tick 1920, time = 1920/480 * 0.5s/quarter = 2s
        let expected = 1920.0 / 480.0 * 0.5;
        assert!((m.tempo_map.tempo_segments[1].start_time - expected).abs() < 1e-6);
    }

    #[test]
    fn rebuild_inserts_implicit_zero_tempo_segment() {
        // Tempo events that don't start at tick 0 should still produce a
        // segment at tick 0 (default 120 BPM) so lookups before the first
        // tempo find something.
        let mut conductor = ConductorData::default();
        conductor.tempo.events.push(yinhe_types::AutomationEvent {
            id: 0,
            tick: 1920,
            value: 60.0,
            shape: yinhe_types::SegmentShape::Step,
        });

        let mut m = YinModel {
            conductor: Arc::new(conductor),
            ..Default::default()
        };
        m.rebuild();
        assert_eq!(m.tempo_map.tempo_segments.len(), 2);
        assert_eq!(m.tempo_map.tempo_segments[0].start_tick, 0);
    }

    fn set_tempo_events(conductor: &mut ConductorData, events: &[(u32, f32)]) {
        for &(tick, value) in events {
            conductor.tempo.events.push(yinhe_types::AutomationEvent {
                id: 0,
                tick,
                value,
                shape: yinhe_types::SegmentShape::Step,
            });
        }
    }

    #[test]
    fn zero_bpm_jumps_to_next_tempo_event() {
        let mut conductor = ConductorData::default();
        set_tempo_events(&mut conductor, &[(0, 120.0), (480, 0.0), (960, 60.0)]);
        let mut m = YinModel {
            conductor: Arc::new(conductor),
            tick_length: 1920,
            ..Default::default()
        };
        m.rebuild_tempo_map();
        let tm = &m.tempo_map;

        assert_eq!(tm.skip_ranges, vec![(480, 960)]);
        // 剪切区间内时间恒定，等于 480 tick 处（0.5s）。
        assert!((tm.tick_to_seconds(480) - 0.5).abs() < 1e-9);
        assert!((tm.tick_to_seconds(700) - 0.5).abs() < 1e-9);
        assert!((tm.tick_to_seconds(960) - 0.5).abs() < 1e-9);
        // 960 起 60 BPM：480 tick = 1s。
        assert!((tm.tick_to_seconds(1440) - 1.5).abs() < 1e-9);
        // 时间 0.499s 还在剪切前；0.5s 直接跳到 960。
        assert!((tm.tick_at_time(0.499) - 479.04).abs() < 0.1);
        assert!((tm.tick_at_time(0.5) - 960.0).abs() < 1e-6);
        assert!((tm.tick_at_time(1.0) - 1200.0).abs() < 1e-6);
        // 剪切段内 BPM 显示 0；目标处恢复 60。
        assert_eq!(tm.bpm_at_tick(700), 0.0);
        assert!((tm.bpm_at_tick(960) - 60.0).abs() < 0.01);

        // 音频片段（秒）：剪切段在原始时间轴上占 0.5s..1.0s。
        assert_eq!(tm.skip_time_ranges.len(), 1);
        assert!((tm.skip_time_ranges[0].0 - 0.5).abs() < 1e-9);
        assert!((tm.skip_time_ranges[0].1 - 1.0).abs() < 1e-9);
        // 跨剪切起点 → 截断。
        let (s, e) = tm.cut_clip_times(0.2, 2.0).unwrap();
        assert!((s - 0.2).abs() < 1e-9);
        assert!((e - 0.5).abs() < 1e-9);
        // 剪切之后 → 左移 0.5s。
        let (s, e) = tm.cut_clip_times(1.2, 2.0).unwrap();
        assert!((s - 0.7).abs() < 1e-9);
        assert!((e - 1.5).abs() < 1e-9);
        // 剪切段内 → 丢弃。
        assert!(tm.cut_clip_times(0.6, 0.9).is_none());
        // 正好结束在剪切起点 → 保留。
        let (s, e) = tm.cut_clip_times(0.4, 0.5).unwrap();
        assert!((s - 0.4).abs() < 1e-9);
        assert!((e - 0.5).abs() < 1e-9);
    }

    #[test]
    fn zero_bpm_skips_consecutive_zeros() {
        let mut conductor = ConductorData::default();
        set_tempo_events(
            &mut conductor,
            &[(0, 120.0), (480, 0.0), (960, 0.0), (1440, 60.0)],
        );
        let mut m = YinModel {
            conductor: Arc::new(conductor),
            tick_length: 1920,
            ..Default::default()
        };
        m.rebuild_tempo_map();
        let tm = &m.tempo_map;

        // 两个 0 合并为一段 [480, 1440)，直接跳到 1440。
        assert_eq!(tm.skip_ranges, vec![(480, 1440)]);
        assert!((tm.tick_to_seconds(700) - 0.5).abs() < 1e-9);
        assert!((tm.tick_to_seconds(1440) - 0.5).abs() < 1e-9);
        assert!((tm.tick_at_time(0.5) - 1440.0).abs() < 1e-6);
    }

    #[test]
    fn zero_bpm_at_start_jumps_to_first_valid_tempo() {
        let mut conductor = ConductorData::default();
        set_tempo_events(&mut conductor, &[(0, 0.0), (960, 60.0)]);
        let mut m = YinModel {
            conductor: Arc::new(conductor),
            tick_length: 1920,
            ..Default::default()
        };
        m.rebuild_tempo_map();
        let tm = &m.tempo_map;

        assert_eq!(tm.skip_ranges, vec![(0, 960)]);
        assert!((tm.tick_to_seconds(0) - 0.0).abs() < 1e-9);
        assert!((tm.tick_to_seconds(500) - 0.0).abs() < 1e-9);
        assert!((tm.tick_to_seconds(960) - 0.0).abs() < 1e-9);
        assert!((tm.tick_to_seconds(1440) - 1.0).abs() < 1e-9);
        assert!((tm.tick_at_time(0.0) - 960.0).abs() < 1e-6);
    }

    #[test]
    fn trailing_zero_bpm_jumps_to_song_end() {
        let mut conductor = ConductorData::default();
        set_tempo_events(&mut conductor, &[(0, 120.0), (960, 0.0)]);
        let mut m = YinModel {
            conductor: Arc::new(conductor),
            tick_length: 1920,
            ..Default::default()
        };
        m.rebuild_tempo_map();
        let tm = &m.tempo_map;

        assert_eq!(tm.skip_ranges, vec![(960, 1920)]);
        assert!((tm.tick_to_seconds(960) - 1.0).abs() < 1e-9);
        assert!((tm.tick_to_seconds(1920) - 1.0).abs() < 1e-9);
        assert!((tm.duration_seconds() - 1.0).abs() < 1e-9);
        assert!((tm.tick_at_time(1.0) - 1920.0).abs() < 1e-6);
    }

    #[test]
    fn zero_bpm_playable_note_end_clamps_crossing_notes() {
        let mut conductor = ConductorData::default();
        set_tempo_events(&mut conductor, &[(0, 120.0), (480, 0.0), (960, 60.0)]);
        let mut m = YinModel {
            conductor: Arc::new(conductor),
            tick_length: 1920,
            ..Default::default()
        };
        m.rebuild_tempo_map();
        let tm = &m.tempo_map;

        // 在剪切段内开始 → 不发声。
        assert_eq!(tm.playable_note_end(600, 700), None);
        // 跨过剪切起点 → 在 480 截断。
        assert_eq!(tm.playable_note_end(0, 1000), Some(480));
        // 结束正好在剪切起点 → 保持。
        assert_eq!(tm.playable_note_end(0, 480), Some(480));
        // 剪切之后 → 原样。
        assert_eq!(tm.playable_note_end(960, 1440), Some(1440));
    }

    #[test]
    fn track_global_channel() {
        let t = TrackData::new(2, 5);
        // (port=2 << 4) | (channel=5) = 0x25
        assert_eq!(t.global_channel(), 0x25);
    }

    #[test]
    fn track_capability_tiers_are_explicit() {
        assert!(
            TrackKind::Midi.allows(TrackContent::Notes)
                && TrackKind::Midi.allows(TrackContent::Automation)
        );
        assert!(
            TrackKind::Audio.allows(TrackContent::AudioClips)
                && TrackKind::Audio.allows(TrackContent::Automation)
        );
        assert!(!TrackKind::Audio.allows(TrackContent::Notes));
        assert!(!TrackKind::Master.allows(TrackContent::Automation));
        assert!(!TrackKind::Master.allows(TrackContent::Notes));
        let folder = TrackKind::Folder.capabilities();
        assert!(!folder.notes && !folder.audio_clips && !folder.automation);
    }

    #[test]
    fn resolve_track_content_skips_folders() {
        let tracks = vec![
            Arc::new(TrackData::new(0, 0)), // 0 Master-ish? new() = Midi
        ];
        let mut tracks = tracks;
        let mut folder = TrackData::new(0, 0);
        folder.kind = TrackKind::Folder;
        tracks.push(Arc::new(folder));
        tracks.push(Arc::new(TrackData::new(0, 1)));
        // 从 MIDI 0 向下拖 1 轨：跳过 Folder，落到 MIDI 2。
        assert_eq!(
            resolve_track_content(&tracks, 0, 1, TrackContent::Notes),
            Some(2)
        );
        // 从 MIDI 2 向上拖 1 轨：跳过 Folder，回到 MIDI 0。
        assert_eq!(
            resolve_track_content(&tracks, 2, -1, TrackContent::Notes),
            Some(0)
        );
        // Folder 本身不允许承载任何内容。
        assert_eq!(
            resolve_track_content(&tracks, 1, 0, TrackContent::Notes),
            None
        );
    }

    #[test]
    fn sanitize_removes_folder_content() {
        use yinhe_types::{AutomationLane, AutomationTarget};
        let mut m = YinModel::new_empty_with_16_tracks();
        Arc::make_mut(&mut m.tracks[1]).kind = TrackKind::Folder;
        Arc::make_mut(&mut m.tracks[1])
            .automation_lanes
            .push(AutomationLane {
                target: AutomationTarget::CC { controller: 1 },
                track: 1,
                events: Vec::new(),
            });
        m.insert_note(
            60,
            yinhe_types::Note {
                id: 1,
                start_tick: 0,
                end_tick: 10,
                velocity: 100,
                track: 1,
            },
        );
        m.rebuild();
        assert!(m.sanitize_track_content());
        assert!(!m.notes[60].iter().any(|n| n.track == 1));
        assert!(m.tracks[1].automation_lanes.is_empty());
    }

    #[test]
    fn master_and_folder_reject_track_automation() {
        use yinhe_types::AutomationTarget;

        let mut master = TrackData::new(0, 0);
        master.kind = TrackKind::Master;
        assert!(!master.allows_automation_target(&AutomationTarget::CC { controller: 7 }));
        assert!(
            !master.allows_automation_target(&AutomationTarget::MixerGain {
                channel: yinhe_types::ChannelId::Master
            })
        );

        let midi = TrackData::new(0, 0);
        assert!(midi.allows_automation_target(&AutomationTarget::CC { controller: 7 }));

        let mut folder = TrackData::new(0, 0);
        folder.kind = TrackKind::Folder;
        assert!(!folder.allows_automation_target(&AutomationTarget::CC { controller: 7 }));
        assert!(
            !folder.allows_automation_target(&AutomationTarget::MixerGain {
                channel: yinhe_types::ChannelId::Master
            })
        );
    }

    #[test]
    fn track_uuid_is_unique() {
        let a = TrackData::new(0, 0);
        let b = TrackData::new(0, 0);
        assert_ne!(a.uuid, b.uuid);
    }

    /// Verify `rebuild_dirty` keeps `track_note_count` / `track_audible_count`
    /// consistent when notes are added/removed/edited. We compare the
    /// incremental update path against a full `rebuild()` from scratch.
    fn note_audible(start: u32, end: u32, key: u8) -> NoteEvent {
        NoteEvent {
            id: 0,
            start_tick: start,
            end_tick: end,
            key,
            velocity: 100,
        }
    }

    fn note_silent(start: u32, end: u32, key: u8) -> NoteEvent {
        NoteEvent {
            id: 0,
            start_tick: start,
            end_tick: end,
            key,
            velocity: 0, // silent — must not count toward `track_audible_count`
        }
    }

    #[test]
    fn rebuild_dirty_keeps_track_stats_consistent() {
        // Build a model with 2 tracks and 4 notes, then mutate it and
        // compare `rebuild_dirty`'s incremental track stats against a
        // full `rebuild()` of the same final state.
        let per_track = vec![
            vec![note_audible(0, 480, 60), note_audible(480, 960, 64)],
            vec![note_silent(0, 480, 60), note_audible(0, 240, 62)],
        ];
        let mut base = YinModel {
            tracks: vec![
                Arc::new(TrackData::new(0, 0)),
                Arc::new(TrackData::new(0, 1)),
            ],
            ..Default::default()
        };
        base.load_track_notes(per_track);

        // Final desired state: same notes as `base` plus one new silent
        // note in bucket 60 (track 1) and one new audible note in
        // bucket 62 (track 1). We compute this in two ways and compare.
        let mut m_inc = base.clone();
        {
            let model = Arc::make_mut(&mut m_inc.notes[60]);
            model.insert_sorted(yinhe_types::Note {
                id: 0,
                start_tick: 960,
                end_tick: 1440,
                velocity: 0,
                track: 1,
            });
        }
        {
            let model = Arc::make_mut(&mut m_inc.notes[62]);
            model.insert_sorted(yinhe_types::Note {
                id: 0,
                start_tick: 240,
                end_tick: 480,
                velocity: 80,
                track: 1,
            });
        }
        m_inc.mark_dirty(60);
        m_inc.mark_dirty(62);
        m_inc.rebuild_dirty();

        let mut m_full = base.clone();
        {
            let model = Arc::make_mut(&mut m_full.notes[60]);
            model.insert_sorted(yinhe_types::Note {
                id: 0,
                start_tick: 960,
                end_tick: 1440,
                velocity: 0,
                track: 1,
            });
        }
        {
            let model = Arc::make_mut(&mut m_full.notes[62]);
            model.insert_sorted(yinhe_types::Note {
                id: 0,
                start_tick: 240,
                end_tick: 480,
                velocity: 80,
                track: 1,
            });
        }
        m_full.rebuild();

        assert_eq!(
            m_inc.track_note_count, m_full.track_note_count,
            "track_note_count drift"
        );
        assert_eq!(
            m_inc.track_audible_count, m_full.track_audible_count,
            "track_audible_count drift"
        );
        assert_eq!(m_inc.note_count, m_full.note_count);
        assert_eq!(m_inc.tick_length, m_full.tick_length);

        // Sanity: track 0 = 2 audible, 0 silent. track 1 = 2 audible, 2 silent.
        assert_eq!(m_full.track_note_count, vec![2, 4]);
        assert_eq!(m_full.track_audible_count, vec![2, 2]);

        // Now test removal: remove a note from bucket 60 in track 0.
        let mut m_del = m_full.clone();
        {
            let model = Arc::make_mut(&mut m_del.notes[60]);
            model.retain(|n| !(n.track == 0 && n.start_tick == 0));
        }
        m_del.mark_dirty(60);
        m_del.rebuild_dirty();

        let mut m_del_ref = m_full.clone();
        {
            let model = Arc::make_mut(&mut m_del_ref.notes[60]);
            model.retain(|n| !(n.track == 0 && n.start_tick == 0));
        }
        m_del_ref.rebuild();

        assert_eq!(
            m_del.track_note_count, m_del_ref.track_note_count,
            "track_note_count drift after remove"
        );
        assert_eq!(
            m_del.track_audible_count, m_del_ref.track_audible_count,
            "track_audible_count drift after remove"
        );
    }

    /// 回归测试：删除全曲最后一个音符（max end_tick 所在音符）后，
    /// `rebuild_dirty` 必须收缩 `tick_length`。
    /// 之前 bug：`new_tick_length` 从 `self.tick_length` 起步只取 max，
    /// 永远不会缩小，导致 select_all_pr/ar 范围、播放结束判定错误。
    #[test]
    fn rebuild_dirty_tick_length_shrinks_after_deleting_last_note() {
        let per_track = vec![
            // track 0: 两个音符，end_tick 分别为 480 和 1920（末尾）
            vec![note_audible(0, 480, 60), note_audible(480, 1920, 62)],
        ];
        let mut m = YinModel {
            tracks: vec![Arc::new(super::TrackData::new(0, 0))],
            ..Default::default()
        };
        m.load_track_notes(per_track);
        m.rebuild();
        assert_eq!(
            m.tick_length, 1920,
            "初始 tick_length 应为末尾音符 end_tick"
        );

        // 删除 end_tick=1920 的末尾音符
        {
            let bucket = Arc::make_mut(&mut m.notes[62]);
            bucket.retain(|n| !(n.start_tick == 480 && n.end_tick == 1920));
        }
        m.mark_dirty(62);
        m.rebuild_dirty();

        // tick_length 必须收缩到 480（剩下的音符 end_tick）
        assert_eq!(
            m.tick_length, 480,
            "删除末尾音符后 tick_length 必须收缩（bug C-3 回归）"
        );

        // 再删掉剩下的音符 → tick_length 应为 0
        {
            let bucket = Arc::make_mut(&mut m.notes[60]);
            bucket.clear();
        }
        m.mark_dirty(60);
        m.rebuild_dirty();
        assert_eq!(m.tick_length, 0, "清空所有音符后 tick_length 必须为 0");
    }

    // -----------------------------------------------------------------------
    // rescale_ppq 测试
    // -----------------------------------------------------------------------

    #[test]
    fn rescale_ppq_doubles_ticks_for_integer_ratio() {
        // 480 → 960：所有 tick ×2，整数比例，精确。
        let per_track = vec![vec![note(0, 480, 60), note(480, 960, 64)]];
        let mut m = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        m.load_track_notes(per_track);
        m.rebuild();
        assert_eq!(m.meta.ppq, 480);

        m.rescale_ppq(960);
        assert_eq!(m.meta.ppq, 960);
        assert_eq!(m.notes[60][0].start_tick, 0);
        assert_eq!(m.notes[60][0].end_tick, 960);
        assert_eq!(m.notes[64][0].start_tick, 960);
        assert_eq!(m.notes[64][0].end_tick, 1920);
        assert_eq!(m.tick_length, 1920);
        assert_eq!(m.tempo_map.ticks_per_beat, 960);
    }

    #[test]
    fn rescale_ppq_halves_ticks() {
        // 960 → 480：所有 tick ÷2，整数比例，精确。
        let per_track = vec![vec![note(0, 960, 60), note(960, 1920, 64)]];
        let mut m = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            meta: ProjectMeta {
                ppq: 960,
                ..Default::default()
            },
            ..Default::default()
        };
        m.load_track_notes(per_track);
        m.rebuild();

        m.rescale_ppq(480);
        assert_eq!(m.meta.ppq, 480);
        assert_eq!(m.notes[60][0].start_tick, 0);
        assert_eq!(m.notes[60][0].end_tick, 480);
        assert_eq!(m.notes[64][0].start_tick, 480);
        assert_eq!(m.notes[64][0].end_tick, 960);
    }

    #[test]
    fn rescale_ppq_scales_automation_and_conductor() {
        // 验证 conductor.tempo / time_sig / track automation / pc 的 tick 也被缩放。
        use yinhe_types::{
            AutomationEvent, AutomationLane, AutomationTarget, PcEvent, SegmentShape, TimeSigEvent,
        };
        let mut conductor = ConductorData::default();
        conductor.tempo.events.push(AutomationEvent {
            id: 0,
            tick: 480,
            value: 120.0,
            shape: SegmentShape::Step,
        });
        conductor.time_sig.push(TimeSigEvent {
            tick: 960,
            numerator: 4,
            denominator: 2,
        });

        let mut t0 = TrackData::new(0, 0);
        t0.automation_lanes = vec![AutomationLane {
            target: AutomationTarget::CC { controller: 7 },
            track: 0,
            events: vec![AutomationEvent {
                id: 0,
                tick: 240,
                value: 100.0,
                shape: SegmentShape::Step,
            }],
        }];
        t0.program_change = vec![PcEvent {
            tick: 120,
            program: 5,
            bank_msb: 0,
            bank_lsb: 0,
        }];

        let mut m = YinModel {
            conductor: Arc::new(conductor),
            tracks: vec![Arc::new(t0)],
            ..Default::default()
        };
        m.rebuild();

        m.rescale_ppq(960);
        // 480→960: ×2
        assert_eq!(m.conductor.tempo.events[0].tick, 960);
        assert_eq!(m.conductor.time_sig[0].tick, 1920);
        assert_eq!(m.tracks[0].automation_lanes[0].events[0].tick, 480);
        assert_eq!(m.tracks[0].program_change[0].tick, 240);
    }

    #[test]
    fn rescale_ppq_noop_when_same() {
        let per_track = vec![vec![note(0, 480, 60)]];
        let mut m = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        m.load_track_notes(per_track);
        m.rebuild();
        let before = m.clone();
        m.rescale_ppq(480);
        assert_eq!(m.notes[60][0].start_tick, before.notes[60][0].start_tick);
        assert_eq!(m.notes[60][0].end_tick, before.notes[60][0].end_tick);
    }

    /// 异步 PPQ 缩放也必须覆盖标记/调号/歌词/和弦（旧实现漏了这些 tick）。
    #[test]
    fn rescale_ppq_with_progress_scales_all_event_lists() {
        use yinhe_types::{
            ChordEvent, KeySigEvent, LyricsEvent, MarkerEvent, ScaleType, TimeSigEvent,
        };

        let mut conductor = ConductorData::default();
        conductor.time_sig.push(TimeSigEvent {
            tick: 240,
            numerator: 3,
            denominator: 2,
        });
        conductor.key_sig.push(KeySigEvent {
            tick: 480,
            root: 0,
            scale: ScaleType::Major,
        });
        conductor.markers.push(MarkerEvent {
            tick: 600,
            text: "A".into(),
        });
        conductor.lyrics.push(LyricsEvent {
            tick: 720,
            text: "la".into(),
        });
        conductor.chord.push(ChordEvent {
            tick: 840,
            text: "C".into(),
        });
        let mut t0 = TrackData::new(0, 0);
        t0.lyrics.push(LyricsEvent {
            tick: 960,
            text: "track".into(),
        });
        t0.chord.push(ChordEvent {
            tick: 1200,
            text: "G".into(),
        });

        let m = YinModel {
            conductor: Arc::new(conductor),
            tracks: vec![Arc::new(t0)],
            ..Default::default()
        };
        let progress = Arc::new(std::sync::Mutex::new(
            crate::model_stats::RescaleProgress::default(),
        ));
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let m = YinModel::rescale_ppq_with_progress(
            m,
            960,
            progress,
            cancel,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        )
        .expect("rescale 应成功");
        assert_eq!(m.conductor.time_sig[0].tick, 480);
        assert_eq!(m.conductor.key_sig[0].tick, 960);
        assert_eq!(m.conductor.markers[0].tick, 1200);
        assert_eq!(m.conductor.lyrics[0].tick, 1440);
        assert_eq!(m.conductor.chord[0].tick, 1680);
        assert_eq!(m.tracks[0].lyrics[0].tick, 1920);
        assert_eq!(m.tracks[0].chord[0].tick, 2400);
    }

    #[test]
    fn rescale_ppq_round_trip_restores_original() {
        // 480 → 960 → 480：整数比例下 round-trip 精确还原。
        let per_track = vec![vec![note(0, 480, 60), note(480, 960, 64)]];
        let mut m = YinModel {
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        m.load_track_notes(per_track);
        m.rebuild();
        let original = m.clone();

        m.rescale_ppq(960);
        m.rescale_ppq(480);

        assert_eq!(m.meta.ppq, 480);
        assert_eq!(m.notes[60][0].start_tick, original.notes[60][0].start_tick);
        assert_eq!(m.notes[60][0].end_tick, original.notes[60][0].end_tick);
        assert_eq!(m.notes[64][0].start_tick, original.notes[64][0].start_tick);
        assert_eq!(m.notes[64][0].end_tick, original.notes[64][0].end_tick);
    }

    // -----------------------------------------------------------------------
    // new_empty_with_16_tracks 测试
    // -----------------------------------------------------------------------

    #[test]
    fn new_empty_with_16_tracks_creates_conductor_plus_16_tracks() {
        let mut m = YinModel::new_empty_with_16_tracks();
        m.rebuild();
        assert_eq!(m.tracks.len(), 17);
        assert_eq!(m.tracks[0].name, "Master");
        assert_eq!(m.tracks[1].name, "Track 1");
        assert_eq!(m.tracks[16].name, "Track 16");
        // Conductor 应在 ch 0
        assert_eq!(m.tracks[0].channel, 0);
        // Track 1 在 ch 0, Track 16 在 ch 15
        assert_eq!(m.tracks[1].channel, 0);
        assert_eq!(m.tracks[16].channel, 15);
        // 新工程不写原生事件：默认 120 BPM + 4/4 由 ProjectMeta 兜底。
        assert!(m.conductor.tempo.events.is_empty());
        assert!(m.conductor.time_sig.is_empty());
        assert_eq!(m.meta.default_bpm, 120.0);
        assert_eq!(m.meta.default_time_sig, (4, 2));
        // tempo_map 应被 rebuild 出来（默认值生效）
        assert_eq!(m.tempo_map.tempo_segments.len(), 1);
        assert_eq!(m.tempo_map.tempo_segments[0].micros_per_quarter, 500_000);
        assert_eq!(m.tempo_map.time_sig_default, (4, 2));
    }

    #[test]
    fn song_info_migrates_legacy_artist_and_copyright_into_artists() {
        let mut meta = ProjectMeta {
            artist: "Legacy".into(),
            copyright: "(c) Label".into(),
            ..Default::default()
        };
        let migrated = SongInfo::from_meta(&meta);
        assert_eq!(migrated.artists.len(), 2, "artist 与 copyright 各自成框");
        assert_eq!(migrated.artists[0].name, "Legacy");
        assert_eq!(migrated.artists[1].name, "(c) Label");
        assert_eq!(migrated.copyright, "Legacy / (c) Label");

        let mut info = SongInfo::from_meta(&meta);
        info.artist = "stale".into();
        info.artists = vec![
            ArtistRef {
                name: "A".into(),
                ..Default::default()
            },
            ArtistRef {
                name: "B".into(),
                ..Default::default()
            },
        ];
        info.apply_to(&mut meta);
        assert_eq!(meta.artists.len(), 2);
        assert_eq!(meta.artist, "A", "兼容字段由首位艺术家同步");
        assert_eq!(meta.copyright, "A / B", "单字段格式写合并文本");

        // 列表为空时保留手填的 artist / copyright。
        info.artists.clear();
        info.artist = "Fallback".into();
        info.copyright = "Keep".into();
        info.apply_to(&mut meta);
        assert_eq!(meta.artist, "Fallback");
        assert_eq!(meta.copyright, "Keep");
    }

    #[test]
    fn new_empty_project_makes_a10_drum() {
        let m = YinModel::new_empty_with_16_tracks();
        assert_eq!(
            m.channel_instruments[9],
            Some(ChannelInstrument {
                bank_msb: 0,
                bank_lsb: 0,
                program: 0,
                is_drum: true,
            }),
            "A10（索引 9）默认 Standard Kit"
        );
        assert_eq!(m.channel_instruments[8], None);
        assert_eq!(m.channel_instruments[10], None);
    }

    /// 旧工程用 `bank_msb == 128` 表示鼓：加载时迁移到显式 `is_drum`，
    /// 并把 bank 归 0（鼓组不占真实 bank 号）。
    #[test]
    fn legacy_drum_bank_migrates_to_explicit_flag() {
        let mut inst = ChannelInstrument {
            bank_msb: 128,
            bank_lsb: 0,
            program: 3,
            is_drum: false,
        };
        inst.normalize_legacy_bank();
        assert!(inst.is_drum);
        assert_eq!((inst.bank_msb, inst.program), (0, 3));

        // 真实 bank（< 128）原样保留，不当鼓。
        let mut melodic = ChannelInstrument {
            bank_msb: 17,
            bank_lsb: 2,
            program: 40,
            is_drum: false,
        };
        melodic.normalize_legacy_bank();
        assert!(!melodic.is_drum);
        assert_eq!(
            (melodic.bank_msb, melodic.bank_lsb, melodic.program),
            (17, 2, 40)
        );
    }

    #[test]
    fn song_info_skips_derived_copyright_mirror() {
        let meta = ProjectMeta {
            artist: "A".into(),
            copyright: "A / B".into(),
            artists: vec![
                ArtistRef {
                    name: "A".into(),
                    ..Default::default()
                },
                ArtistRef {
                    name: "B".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let info = SongInfo::from_meta(&meta);
        assert_eq!(info.artists.len(), 2, "派生合并文本不能再变成艺术家 3");
    }

    #[test]
    fn audio_clip_warp_maps_progress_and_reverse() {
        let mut c = clip(1, 0.0, 2.0, 0.0, 0.0);
        c.offset_seconds = 0.25;
        c.warp = Some(WarpMap::identity(4.0, 0.25, 2.0, true));
        assert!((c.source_seconds_at_progress(0.0, false).unwrap() - 0.25).abs() < 1e-9);
        assert!((c.source_seconds_at_progress(0.5, false).unwrap() - 1.25).abs() < 1e-9);
        assert!((c.source_seconds_at_progress(1.0, false).unwrap() - 2.25).abs() < 1e-9);
        // 反向：进度 0 从素材尾开始。
        assert!((c.source_seconds_at_progress(0.0, true).unwrap() - 2.25).abs() < 1e-9);
        assert!((c.source_seconds_at_progress(1.0, true).unwrap() - 0.25).abs() < 1e-9);
    }

    #[test]
    fn clip_fade_gain_endpoints_and_midpoint() {
        assert!((clip_fade_gain(0.0, 2.0, 0.5, 0.5) - 0.0).abs() < 1e-6);
        assert!((clip_fade_gain(2.0, 2.0, 0.5, 0.5) - 0.0).abs() < 1e-6);
        assert!((clip_fade_gain(1.0, 2.0, 0.5, 0.5) - 1.0).abs() < 1e-6);
        assert!((clip_fade_gain(0.25, 2.0, 0.5, 0.0) - 0.5).abs() < 1e-6);
        // 超长 fade 在位置 0.5 处按 0.5/10 线性，不会越界。
        assert!((clip_fade_gain(0.5, 1.0, 10.0, 0.0) - 0.05).abs() < 1e-6);
    }

    #[test]
    fn audio_clip_follows_tempo_change() {
        let mut m = YinModel::default();
        let mut track = TrackData::new(0, 0);
        let mut c = clip(1, 0.0, 2.0, 0.0, 0.0);
        c.offset_seconds = 0.25;
        track.audio_clips.push(c);
        m.tracks.push(Arc::new(track));
        m.rebuild_tempo_map(); // 120 BPM 默认 → 2s = 4 beats

        let c = &m.tracks[0].audio_clips[0];
        assert!((c.start_beat.unwrap() - 0.0).abs() < 1e-6);
        assert!((c.warp.as_ref().unwrap().beat_span() - 4.0).abs() < 1e-6);
        assert!((c.warp.as_ref().unwrap().source_span() - 2.0).abs() < 1e-6);

        // 240 BPM：同样 4 beats 应缩成 1s，素材跨度不变。
        let conductor = Arc::make_mut(&mut m.conductor);
        set_tempo_events(conductor, &[(0, 240.0)]);
        m.rebuild_tempo_map();
        let c = &m.tracks[0].audio_clips[0];
        assert!((c.start_seconds - 0.0).abs() < 1e-6);
        assert!(
            (c.duration_seconds - 1.0).abs() < 1e-6,
            "{}",
            c.duration_seconds
        );
        assert!((c.warp.as_ref().unwrap().source_span() - 2.0).abs() < 1e-6);

        // 用户移动片段到 2s：beat 锚点按 240 BPM 变成 8 beats。
        let track = Arc::make_mut(&mut m.tracks[0]);
        track.audio_clips[0].start_seconds = 2.0;
        m.sync_audio_clip_starts();
        let c = &m.tracks[0].audio_clips[0];
        assert!(
            (c.start_beat.unwrap() - 8.0).abs() < 1e-6,
            "{:?}",
            c.start_beat
        );
    }

    #[test]
    fn c_audio_target_maps_shared_midi_to_ap() {
        let track = TrackData::new(0, 3);
        assert_eq!(
            track.effective_audio_target(),
            Some(TrackAudioTarget::Ap {
                ap: ApGroupId::new(3)
            })
        );
    }

    #[test]
    fn c_audio_target_maps_per_track_lc_to_own_lc() {
        let mut track = TrackData::new(0, 3);
        let lc = LogicalChannelId(yinhe_types::TRACK_LC_BASE);
        track.lc = Some(lc);
        assert_eq!(
            track.effective_audio_target(),
            Some(TrackAudioTarget::OwnLc {
                lc,
                rack: Some(RackId::new(3))
            })
        );
    }

    #[test]
    fn c_audio_target_maps_audio_track_to_own_lc() {
        let mut track = TrackData::new(0, 0);
        track.kind = TrackKind::Audio;
        track.audio_channel = Some(2);
        assert_eq!(
            track.effective_audio_target(),
            Some(TrackAudioTarget::OwnLc {
                lc: LogicalChannelId(2),
                rack: None
            })
        );
    }

    /// 同一 lane 同 tick 多个事件：保留最后到达值（MIDI 后写覆盖），不保留首个。
    #[test]
    fn renumber_automation_keeps_last_same_tick_event() {
        let mut t = TrackData::new(0, 0);
        t.automation_lanes = vec![AutomationLane {
            target: AutomationTarget::PitchBend,
            track: 0,
            events: vec![
                AutomationEvent {
                    id: 0,
                    tick: 10,
                    value: 0.25,
                    shape: SegmentShape::Step,
                },
                AutomationEvent {
                    id: 0,
                    tick: 10,
                    value: 0.75,
                    shape: SegmentShape::Step,
                },
                AutomationEvent {
                    id: 0,
                    tick: 20,
                    value: 0.5,
                    shape: SegmentShape::Step,
                },
            ],
        }];
        let mut model = YinModel {
            tracks: vec![Arc::new(t)],
            ..Default::default()
        };
        model.renumber_automation_ids();
        let events = &model.tracks[0].automation_lanes[0].events;
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].tick, 10);
        assert_eq!(events[0].value, 0.75);
        assert_eq!(events[1].tick, 20);
    }

    /// keep_duplicates 版本保留同 lane 同 tick 的全部事件并稳定排序。
    #[test]
    fn renumber_automation_keep_duplicates_preserves_same_tick_order() {
        let mut t = TrackData::new(0, 0);
        t.automation_lanes = vec![AutomationLane {
            target: AutomationTarget::CC { controller: 73 },
            track: 0,
            events: vec![
                AutomationEvent {
                    id: 0,
                    tick: 10,
                    value: 0.25,
                    shape: SegmentShape::Step,
                },
                AutomationEvent {
                    id: 0,
                    tick: 10,
                    value: 0.75,
                    shape: SegmentShape::Step,
                },
                AutomationEvent {
                    id: 0,
                    tick: 20,
                    value: 0.5,
                    shape: SegmentShape::Step,
                },
            ],
        }];
        let mut model = YinModel {
            tracks: vec![Arc::new(t)],
            ..Default::default()
        };
        model.renumber_automation_ids_keep_duplicates();
        let events = &model.tracks[0].automation_lanes[0].events;
        assert_eq!(events.len(), 3);
        assert_eq!((events[0].tick, events[0].value), (10, 0.25));
        assert_eq!((events[1].tick, events[1].value), (10, 0.75));
        assert_eq!((events[2].tick, events[2].value), (20, 0.5));
        assert!(events.iter().all(|e| e.id != 0));
    }

    /// v10 迁移：旧 Param PB/RPN0 转原生 target 并合并同名 lane；
    /// 旧 RPN0 半音值重新编码为 14-bit。
    #[test]
    fn migrate_v10_automation_merges_and_rewrites_pbs() {
        use yinhe_types::automation::{ParamDevice, builtin_synth_param};
        let mut t = TrackData::new(0, 0);
        t.automation_lanes = vec![
            AutomationLane {
                target: AutomationTarget::Param {
                    device: ParamDevice::ChannelInstrument { channel: 0 },
                    id: builtin_synth_param::PITCH_BEND,
                    name: String::new(),
                },
                track: 0,
                events: vec![AutomationEvent {
                    id: 0,
                    tick: 0,
                    value: 8192.0 / 16383.0,
                    shape: SegmentShape::Step,
                }],
            },
            AutomationLane {
                target: AutomationTarget::Param {
                    device: ParamDevice::ChannelInstrument { channel: 0 },
                    id: builtin_synth_param::PB_SENSITIVITY,
                    name: String::new(),
                },
                track: 0,
                events: vec![AutomationEvent {
                    id: 0,
                    tick: 0,
                    value: 12.0 / 127.0,
                    shape: SegmentShape::Step,
                }],
            },
            AutomationLane {
                target: AutomationTarget::Rpn { parameter: 0 },
                track: 0,
                events: vec![AutomationEvent {
                    id: 0,
                    tick: 10,
                    value: 24.0 / 127.0,
                    shape: SegmentShape::Step,
                }],
            },
        ];
        let mut model = YinModel {
            tracks: vec![Arc::new(t)],
            ..Default::default()
        };
        model.migrate_v10_automation_targets();
        let lanes = &model.tracks[0].automation_lanes;
        assert!(
            lanes
                .iter()
                .any(|l| l.target == AutomationTarget::PitchBend)
        );
        let rpn0 = lanes
            .iter()
            .find(|l| l.target == AutomationTarget::Rpn { parameter: 0 })
            .expect("RPN0 lane");
        assert_eq!(rpn0.events.len(), 2);
        assert!((rpn0.events[0].value * 16383.0 - (12u16 << 7) as f32).abs() < 1.0);
        assert!((rpn0.events[1].value * 16383.0 - (24u16 << 7) as f32).abs() < 1.0);
    }

    #[test]
    fn region_ids_allocate_monotonically_and_sync_from_loaded_regions() {
        let mut m = YinModel::default();
        assert_eq!(m.alloc_region_id(), Some(yinhe_types::RegionId(1)));
        assert_eq!(m.alloc_region_id(), Some(yinhe_types::RegionId(2)));
        let geometry = yinhe_types::Region::swept_line((0.0, 60.0), (480.0, 62.0), 120.0);
        let region = yinhe_types::MirinaeRegion::new(yinhe_types::RegionId(9), 0, geometry, 100);
        assert!(m.insert_region(region.clone()));
        assert!(!m.insert_region(region.clone()), "重复 id 应拒绝");
        assert_eq!(m.next_region_id, 10);
        let mut loaded = YinModel::default();
        loaded.regions.insert(yinhe_types::RegionId(42), region);
        loaded.sync_next_region_id();
        assert_eq!(loaded.next_region_id, 43);
        assert_eq!(loaded.regions_in_track(0).count(), 1);
    }

    #[test]
    fn region_views_include_generated_notes_without_touching_raw_notes() {
        let mut m = YinModel {
            meta: ProjectMeta {
                ppq: 480,
                ..Default::default()
            },
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        let geometry = yinhe_types::Region::swept_line((0.0, 62.0), (480.0, 64.0), 120.0);
        let region = yinhe_types::MirinaeRegion::new(yinhe_types::RegionId(1), 0, geometry, 90);
        m.insert_region(region);
        m.bump_region_revision();
        assert!(m.has_region_notes(62), "统计未同步也应按解析结果判定命中");
        assert_eq!(yinhe_types::NoteSource::region_note_count(&m, 62), 1);
        m.rebuild_region_stats();
        assert_eq!(m.note_count, 0, "区域不写回权威音符桶");
        assert!(m.notes[62].is_empty());
        let mut region_notes = Vec::new();
        yinhe_types::NoteSource::collect_region_notes(&m, 62, &mut region_notes);
        assert_eq!(region_notes.len(), 1);
        assert_eq!(region_notes[0].velocity, 90);
        assert_eq!(m.view_note_count(), 3, "62..=64 每行一颗");
        assert!(m.view_tick_length() > 0);

        // 原始音符编辑不复制进区域派生桶；合并流按 start_tick 输出两者。
        let region_revs_before = m.region_revisions;
        m.insert_note(
            62,
            Note {
                id: 77,
                start_tick: 240,
                end_tick: 300,
                velocity: 50,
                track: 0,
            },
        );
        m.sync_region_stats();
        assert_eq!(
            m.region_revisions, region_revs_before,
            "普通音符编辑不得推进区域派生版本"
        );
        assert_eq!(m.notes[62].len(), 1, "权威桶只保留手工音符");
        let merged: Vec<yinhe_types::Note> =
            yinhe_types::NoteSource::key_notes_all(&m, 62).collect();
        assert_eq!(merged.len(), 2);
        assert!(
            merged
                .windows(2)
                .all(|w| w[0].start_tick <= w[1].start_tick)
        );
        assert!(merged.iter().any(|n| n.id == 77 && n.end_tick == 300));
        assert_eq!(region_notes.len(), 1, "区域流不含普通音符");

        // 删除最后一个区域必须清理全部派生统计/长度/计数，并让 GPU 感知脏 key。
        let rev_before = m.note_revisions[63];
        m.remove_region(yinhe_types::RegionId(1));
        m.bump_region_revision();
        m.rebuild_region_stats();
        assert!(m.region_active_keys.iter().all(|&active| !active));
        assert_eq!(m.region_note_count, 0);
        assert_eq!(m.region_max_end_tick, 0);
        assert!(m.note_revisions[63] > rev_before);
        assert_eq!(m.notes[62].len(), 1);
    }

    #[test]
    fn rescale_ppq_scales_region_geometry_and_links() {
        let mut m = YinModel {
            meta: ProjectMeta {
                ppq: 480,
                ..Default::default()
            },
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        let geometry = yinhe_types::Region::swept_line((0.0, 60.0), (480.0, 64.0), 120.0);
        let link = geometry
            .primary_contour()
            .and_then(yinhe_types::region_edit::quick_link)
            .unwrap();
        let mut region =
            yinhe_types::MirinaeRegion::new(yinhe_types::RegionId(1), 0, geometry, 100);
        region.links.push(link);
        m.insert_region(region);
        m.bump_region_revision();
        m.rebuild_region_stats();
        let mut region_notes = Vec::new();
        yinhe_types::NoteSource::collect_region_notes(&m, 62, &mut region_notes);
        let before = region_notes.len();
        assert!(before > 0);

        m.rescale_ppq(960);
        let r = m.region(yinhe_types::RegionId(1)).unwrap();
        let anchors = &r.geometry.primary_contour().unwrap().anchors;
        assert_eq!(anchors[1].tick, 960.0);
        // 主/跟随段控制点偏移时间分量也按比例缩放。
        assert_eq!(r.links[0].offsets[0].0, 240.0);
        let mut region_notes = Vec::new();
        yinhe_types::NoteSource::collect_region_notes(&m, 62, &mut region_notes);
        assert!(!region_notes.is_empty(), "缩放后区域统计应重建");
    }

    #[test]
    fn region_geometry_changes_bump_note_revisions_for_gpu_dirty_keys() {
        let mut m = YinModel {
            meta: ProjectMeta {
                ppq: 480,
                ..Default::default()
            },
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            ..Default::default()
        };
        let geometry = yinhe_types::Region::swept_line((0.0, 60.0), (480.0, 64.0), 120.0);
        m.insert_region(yinhe_types::MirinaeRegion::new(
            yinhe_types::RegionId(1),
            0,
            geometry.clone(),
            100,
        ));
        m.bump_region_revision();
        m.rebuild_region_stats();
        let before: Vec<u64> = (60..=64).map(|k| m.note_revisions[k]).collect();
        assert!(
            before.iter().any(|&r| r > 0),
            "区域 key 应推进 note_revisions"
        );

        // 移动区域到另一组音高：旧 key 与新 key 都要推进，GPU 才会清旧画新。
        let mut moved = geometry;
        moved.translate(0.0, 10.0);
        m.region_mut(yinhe_types::RegionId(1)).unwrap().geometry = moved;
        m.bump_region_revision();
        m.rebuild_region_stats();
        for k in 60..=64 {
            assert!(m.note_revisions[k] > before[k - 60]);
            assert!(m.region_revisions[k] > 0);
            assert!(!m.has_region_notes(k as u8), "旧 key 统计应清空");
        }
        assert!(m.has_region_notes(70), "新 key 应记录统计");
        assert!(m.note_revisions[70] > 0);
        assert!(m.region_revisions[70] > 0);
    }

    #[test]
    fn region_id_allocator_does_not_wrap_when_exhausted() {
        let mut m = YinModel {
            next_region_id: u32::MAX,
            ..Default::default()
        };
        assert_eq!(m.alloc_region_id(), None);
        assert_eq!(m.next_region_id, u32::MAX);
    }

    #[test]
    fn track_display_name_falls_back_only_for_empty_names() {
        assert_eq!(track_display_name("", 1), "Track 1");
        assert_eq!(track_display_name("   ", 3), "Track 3");
        assert_eq!(track_display_name("Lead", 3), "Lead");
        let info = TrackInfo {
            index: 7,
            name: String::new(),
            note_count: 0,
            event_count: 0,
            port: 0,
            channel: 0,
        };
        assert_eq!(info.display_name(), "Track 7");
    }
}

/// Display-oriented track info derived from `TrackData` for UI panels.
#[derive(Clone, Debug)]
pub struct TrackInfo {
    pub index: u16,
    pub name: String,
    pub note_count: u32,
    pub event_count: u64,
    pub port: u8,
    pub channel: u8,
}

impl TrackInfo {
    /// 显示用轨名：空名只在界面回退为 `Track {index}`，不写回数据。
    pub fn display_name(&self) -> String {
        track_display_name(&self.name, self.index as usize)
    }
}

/// 轨道显示名：空轨名（未命名 MIDI 轨或用户清空）只在显示层回退为
/// `Track {index}`，不写回 `TrackData.name`，避免导出 MIDI 时凭空写入名字。
pub fn track_display_name(name: &str, index: usize) -> String {
    if name.trim().is_empty() {
        format!("Track {index}")
    } else {
        name.to_string()
    }
}
