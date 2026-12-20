//! 工作区配置档（DAW / 黑乐谱）。
//!
//! 工作区只影响「运行时激活」和「呈现层可见性」，不改工程数据：
//! - 黑乐谱工作区不创建插件实例，宿主自然回退到内置 CpuSynth；
//! - 发给音频引擎的混音参数做只读中性化，不写回 [`crate::document::Document`]。
//!
//! 能力查询集中在本模块，UI 与动作层只问 `Profile::has`，禁止散落
//! `if profile == ...`。新增能力必须声明它是否属于 DAW，否则编译不过。

use serde::{Deserialize, Serialize};
use yinhe_mixer::{ChannelSend, MixerParams, StripParams};
use yinhe_types::ChannelId;

/// 工作区配置档。
///
/// 中文 UI 文案分别为「DAW 工作区」和「黑乐谱工作区」。代码里不复用
/// `Workspace`：那个类型是多文档栈，语义不同。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    /// 完整 DAW：混音台、插件、音频轨、自动化全部开放。
    #[default]
    Daw,
    /// 黑乐谱：只保留 MIDI 编辑与内置音源，插件配置保留但不激活。
    BlackMidi,
}

/// DAW 工作区暂时隐藏：当前只开放黑乐谱工作区，相关入口不显示。
/// 黑乐谱功能完成后改回 `true` 即可恢复工作区切换。
pub const DAW_WORKSPACE_AVAILABLE: bool = false;

impl Profile {
    pub const ALL: [Self; 2] = [Self::Daw, Self::BlackMidi];

    /// 当前版本是否向用户开放该工作区。
    pub const fn available(self) -> bool {
        match self {
            Self::Daw => DAW_WORKSPACE_AVAILABLE,
            Self::BlackMidi => true,
        }
    }

    /// 该工作区是否开放某个能力。
    pub const fn has(self, cap: Cap) -> bool {
        match self {
            Self::Daw => true,
            Self::BlackMidi => !cap.is_daw(),
        }
    }
}

/// 功能能力。按「能力」而不是「控件」标记：一个能力会同时影响菜单、
/// 快捷键、面板、动作 dispatch 和插件实例激活。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cap {
    // ── 核心：两个工作区都开放 ──
    /// 音符/事件编辑、量化、MIDI 导入导出、走带。
    MidiEdit,
    /// 通道默认乐器、SoundFont 音色库、试听。
    SoundFont,
    /// CC / PitchBend / RPN / NRPN / Tempo 自动化 lane。
    MidiAutomation,
    /// 轨道静音（skip mask）。
    TrackMute,
    /// 输出设备、采样率、缓冲区、复音数。
    AudioDevice,

    // ── DAW 专属：黑乐谱工作区禁用 ──
    /// VST3 / CLAP 乐器、乐器机架、更换乐器。
    PluginInstrument,
    /// insert 效果器机架、插件参数面板。
    PluginEffect,
    /// 插件扫描、扫描按钮、插件选择器。
    PluginScan,
    /// 插件原生窗口。
    PluginGui,
    /// 新建/导入/编辑音频轨。
    AudioTrack,
    /// 录音（MIDI/音频）与「写入自动化」模式。黑乐谱工作区不提供。
    Recording,
    /// 冻结 LC、bounce。
    Freeze,
    /// MIX 视图、混音台、设备链、主输出表。
    MixerView,
    /// 通道条音量/声像/静音 UI。
    MixerStrip,
    /// AP/LC 输出路由、Rack 输出模式。
    MixerRouting,
    /// 任意通道 send。
    MixerSend,
    /// Master insert 链。
    MixerMastering,
    /// `MixerGain` / `MixerPan` / `MixerSend` / `InsertParam` lane。
    MixerAutomation,
    /// 电平表、频谱、响度、示波器。
    MeterPanel,
    /// Clip 块与 CLIP 模式。
    Clip,
    /// 分轨导出、插件渲染选项。
    StemExport,
}

impl Cap {
    pub const ALL: [Self; 21] = [
        Self::MidiEdit,
        Self::SoundFont,
        Self::MidiAutomation,
        Self::TrackMute,
        Self::AudioDevice,
        Self::PluginInstrument,
        Self::PluginEffect,
        Self::PluginScan,
        Self::PluginGui,
        Self::AudioTrack,
        Self::Recording,
        Self::Freeze,
        Self::MixerView,
        Self::MixerStrip,
        Self::MixerRouting,
        Self::MixerSend,
        Self::MixerMastering,
        Self::MixerAutomation,
        Self::MeterPanel,
        Self::Clip,
        Self::StemExport,
    ];

    /// 是否属于 DAW 专属能力。新增能力时必须在这里给出归属，
    /// 否则会因 match 不完整而编译失败。
    pub const fn is_daw(self) -> bool {
        match self {
            Self::MidiEdit
            | Self::SoundFont
            | Self::MidiAutomation
            | Self::TrackMute
            | Self::AudioDevice => false,

            Self::PluginInstrument
            | Self::PluginEffect
            | Self::PluginScan
            | Self::PluginGui
            | Self::AudioTrack
            | Self::Recording
            | Self::Freeze
            | Self::MixerView
            | Self::MixerStrip
            | Self::MixerRouting
            | Self::MixerSend
            | Self::MixerMastering
            | Self::MixerAutomation
            | Self::MeterPanel
            | Self::Clip
            | Self::StemExport => true,
        }
    }
}

/// 生成一份发给音频引擎的混音参数。
///
/// DAW 工作区原样返回；黑乐谱工作区做只读中性化（见 [`neutral_mixer`]）。
/// 返回值不写回工程，切换工作区后工程里的混音设置仍然完整。
pub fn engine_mixer_params(params: &MixerParams, profile: Profile) -> MixerParams {
    match profile {
        Profile::Daw => params.clone(),
        Profile::BlackMidi => neutral_mixer(params),
    }
}

/// 黑乐谱工作区的混音中性化：
///
/// - 所有 strip 归零（0 dB / 居中 / 非 mute / 非 solo）；
/// - insert 链清空、节点全部直连 Master；
/// - 混音自动化 lane 清空（否则播放时 `MixerGain/Pan/Send` 仍会实时求值）；
/// - 冻结音频回退为实时输出；
/// - `channel_sends` 重建为「每个节点 → Master，1.0」。
///
/// 保留：节点/AP 结构、`racks[].instruments`、`racks[].output_mode`、
/// 轨道 mute/solo（skip mask 不走这里）、Master 限幅器。
fn neutral_mixer(params: &MixerParams) -> MixerParams {
    let mut out = params.clone();

    for node in &mut out.nodes {
        node.strip = StripParams::default();
        node.inserts.clear();
        node.output = None;
        node.automation.clear();
        node.freeze = None;
    }
    out.master.strip = StripParams::default();
    out.master.inserts.clear();
    out.master.automation.clear();
    out.master.freeze = None;

    // 不能简单清空：序列化的 MixerParams 依赖每个节点到 Master 的发送出声。
    // 这里重建为中性直连，顺带去掉所有 bus/send 路由。
    let node_ids: Vec<ChannelId> = out.nodes.iter().map(|node| node.id).collect();
    out.channel_sends = node_ids
        .into_iter()
        .map(|id| ChannelSend::new(id, ChannelId::Master, 1.0, false))
        .collect();

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_mixer::{FrozenAudio, InsertRef, MixerNode};
    use yinhe_types::{AutomationLane, AutomationTarget, ChannelSource, LogicalChannelId};

    fn channel() -> ChannelId {
        ChannelId::lc(LogicalChannelId(1))
    }

    fn daw_params() -> MixerParams {
        let mut params = MixerParams::default();
        let mut node = MixerNode::logical_channel(LogicalChannelId(1), ChannelSource::Track(0));
        node.strip = StripParams {
            gain: 0.5,
            pan: -0.4,
            mute: true,
        };
        node.inserts.push(InsertRef {
            name: "effect".into(),
            ..InsertRef::default()
        });
        node.output = Some(ChannelId::master());
        node.automation.push(AutomationLane {
            target: AutomationTarget::MixerGain { channel: channel() },
            track: 0,
            events: Vec::new(),
        });
        node.freeze = Some(FrozenAudio {
            source: "frozen".into(),
            source_revision: 1,
            sample_rate: 48000,
            frames: 1024,
        });
        params.nodes.push(node);

        let mut master = MixerNode::master();
        master.strip.gain = 0.25;
        master.inserts.push(InsertRef {
            name: "master-effect".into(),
            ..InsertRef::default()
        });
        params.master = master;

        // 一条通往非 Master 的 bus send，黑乐谱下必须被移除。
        params.channel_sends.push(ChannelSend::new(
            channel(),
            ChannelId::lc(LogicalChannelId(2)),
            0.4,
            true,
        ));
        params.racks[0].instruments.push(InsertRef {
            name: "instrument".into(),
            ..InsertRef::default()
        });
        params
    }

    #[test]
    fn core_and_daw_capabilities_are_disjoint() {
        for cap in Cap::ALL {
            assert!(Profile::Daw.has(cap), "DAW 工作区必须开放 {cap:?}");
            if cap.is_daw() {
                assert!(
                    !Profile::BlackMidi.has(cap),
                    "黑乐谱工作区不应开放 DAW 能力 {cap:?}"
                );
            } else {
                assert!(
                    Profile::BlackMidi.has(cap),
                    "黑乐谱工作区必须保留核心能力 {cap:?}"
                );
            }
        }
    }

    #[test]
    fn black_midi_neutralizes_mixer_without_touching_source() {
        let source = daw_params();
        let out = engine_mixer_params(&source, Profile::BlackMidi);

        let node = &out.nodes[0];
        assert_eq!(node.strip, StripParams::default());
        assert!(node.inserts.is_empty());
        assert!(node.output.is_none());
        assert!(node.automation.is_empty());
        assert!(node.freeze.is_none());

        assert_eq!(out.master.strip, StripParams::default());
        assert!(out.master.inserts.is_empty());
        assert!(out.master.automation.is_empty());
        assert!(out.master.freeze.is_none());

        assert_eq!(out.channel_sends.len(), out.nodes.len());
        for send in &out.channel_sends {
            assert_eq!(send.target, ChannelId::Master);
            assert_eq!(send.amount, 1.0);
            assert!(!send.pre_fader);
        }

        // 配置保留：切回 DAW 后还要靠它恢复乐器。
        assert_eq!(out.racks, source.racks);
        assert_eq!(out.racks[0].instruments.len(), 1);

        // 工程数据必须原样不动。
        assert_eq!(source.nodes[0].strip.gain, 0.5);
        assert_eq!(source.nodes[0].inserts.len(), 1);
        assert_eq!(source.nodes[0].automation.len(), 1);
        assert!(source.nodes[0].freeze.is_some());
        assert_eq!(source.channel_sends.len(), 1);
        assert_eq!(source.master.strip.gain, 0.25);
    }

    #[test]
    fn daw_profile_returns_an_unchanged_copy() {
        let source = daw_params();
        assert_eq!(engine_mixer_params(&source, Profile::Daw), source);
    }

    #[test]
    fn profile_serde_roundtrip() {
        for profile in Profile::ALL {
            let json = serde_json::to_string(&profile).unwrap();
            assert_eq!(
                serde_json::from_str::<Profile>(&json).unwrap(),
                profile,
                "profile serde 往返失败: {json}"
            );
        }
    }
}
