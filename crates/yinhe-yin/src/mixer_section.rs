//! 混音段（.yin 可选第 4 段）编解码：version u32 LE + zstd(postcard)。

use std::io::Cursor;

use yinhe_mixer::MixerParams;

use crate::codec::{deserialize_postcard, encode_versioned_section, serialize_postcard};
use crate::error::YinError;

/// 混音段格式版本（段内前 4 字节）。
///
/// v10：`StripParams` 末尾带 `solo` 位（历史格式，只读迁移）。
/// v11：听感收敛为单一静音位 `mute`，不再序列化 solo。
const MIXER_SECTION_VERSION: u32 = 11;
const LEGACY_MIXER_SECTION_VERSION: u32 = 10;

/// v10 的通道 strip（`solo` 在 `mute` 之后）。
#[derive(serde::Serialize, serde::Deserialize)]
struct LegacyStripParams {
    gain: f32,
    pan: f32,
    mute: bool,
    solo: bool,
}

/// v10 的混音节点（字段顺序必须与当时 `MixerNode` 一致）。
#[derive(serde::Serialize, serde::Deserialize)]
struct LegacyMixerNode {
    id: yinhe_types::ChannelId,
    source: yinhe_types::ChannelSource,
    strip: LegacyStripParams,
    #[serde(default)]
    inserts: Vec<yinhe_mixer::InsertRef>,
    #[serde(default)]
    output: Option<yinhe_types::ChannelId>,
    #[serde(default)]
    automation: Vec<yinhe_types::AutomationLane>,
    #[serde(default)]
    freeze: Option<yinhe_mixer::FrozenAudio>,
}

/// v10 的整份混音参数（字段顺序必须与当时 `MixerParams` 一致）。
#[derive(serde::Serialize, serde::Deserialize)]
struct LegacyMixerParams {
    racks: Vec<yinhe_mixer::RackParams>,
    aps: Vec<yinhe_mixer::ApGroup>,
    channel_sends: Vec<yinhe_mixer::ChannelSend>,
    nodes: Vec<LegacyMixerNode>,
    master: LegacyMixerNode,
    next_instrument_uid: u64,
    next_lc_id: yinhe_types::LogicalChannelId,
}

impl LegacyMixerParams {
    /// 旧规则：任一通道 solo 时只有 solo 通道输出（solo 压过 mute）。
    /// 迁移为单一静音位：`mute = any_solo ? !solo : mute`。
    fn migrate_into(self) -> MixerParams {
        let any_solo = self.nodes.iter().any(|n| n.strip.solo);
        let convert_node = |node: LegacyMixerNode, migrate_group: bool| {
            let muted = if migrate_group && any_solo {
                !node.strip.solo
            } else {
                node.strip.mute
            };
            yinhe_mixer::MixerNode {
                id: node.id,
                source: node.source,
                strip: yinhe_mixer::StripParams {
                    gain: node.strip.gain,
                    pan: node.strip.pan,
                    mute: muted,
                },
                inserts: node.inserts,
                output: node.output,
                automation: node.automation,
                freeze: node.freeze,
            }
        };
        MixerParams {
            racks: self.racks,
            aps: self.aps,
            channel_sends: self.channel_sends,
            nodes: self
                .nodes
                .into_iter()
                .map(|node| convert_node(node, true))
                .collect(),
            master: convert_node(self.master, false),
            next_instrument_uid: self.next_instrument_uid,
            next_lc_id: self.next_lc_id,
        }
    }
}

/// 编码混音段：version u32 LE + zstd(postcard MixerParams)。
pub(crate) fn encode_mixer_section(mixer: &MixerParams, level: i32) -> Result<Vec<u8>, YinError> {
    let payload = serialize_postcard(mixer)?;
    encode_versioned_section(MIXER_SECTION_VERSION, &payload, level)
}

/// 解码混音段。版本不符或损坏时记日志并返回 None（不阻断工程加载）。
pub(crate) fn decode_mixer_section(section: &[u8]) -> Option<MixerParams> {
    if section.len() < 4 {
        return None;
    }
    let version = u32::from_le_bytes(section[..4].try_into().ok()?);
    let payload = zstd::decode_all(Cursor::new(&section[4..])).ok()?;
    let mut params = match version {
        LEGACY_MIXER_SECTION_VERSION => {
            let legacy = deserialize_postcard::<LegacyMixerParams>(&payload)
                .map_err(|e| tracing::warn!("v10 混音段解析失败，忽略混音设置: {e}"))
                .ok()?;
            legacy.migrate_into()
        }
        MIXER_SECTION_VERSION => deserialize_postcard::<MixerParams>(&payload)
            .map_err(|e| tracing::warn!("v11 混音段解析失败，忽略混音设置: {e}"))
            .ok()?,
        _ => {
            tracing::warn!("混音段版本 {version} 不受支持，忽略混音设置");
            return None;
        }
    };
    params.ensure_len();
    Some(params)
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::ChannelId;
    use yinhe_types::ChannelSource;

    #[test]
    fn current_version_roundtrips_nodes() {
        let mut mixer = MixerParams::default();
        mixer.ensure_len();
        let track_lc = mixer.add_track_lc(0);
        let audio_lc = mixer.ensure_lc_node(ChannelSource::Audio(0));
        mixer.set_node_output(ChannelId::Lc(track_lc), Some(ChannelId::Lc(audio_lc)));
        mixer
            .node_mut(ChannelId::Lc(track_lc))
            .expect("track lc")
            .automation
            .push(yinhe_types::AutomationLane {
                target: yinhe_types::AutomationTarget::MixerGain {
                    channel: ChannelId::Lc(track_lc),
                },
                track: 0,
                events: vec![yinhe_types::AutomationEvent {
                    id: 1,
                    tick: 0,
                    value: 0.75,
                    shape: yinhe_types::SegmentShape::Step,
                }],
            });
        mixer
            .node_mut(ChannelId::Lc(track_lc))
            .expect("track lc")
            .freeze = Some(yinhe_mixer::FrozenAudio {
            source: "frozen-lc".into(),
            source_revision: 7,
            sample_rate: 48_000,
            frames: 1234,
        });
        mixer
            .node_mut(ChannelId::Lc(track_lc))
            .expect("track lc")
            .strip
            .gain = 0.25;

        let section = encode_mixer_section(&mixer, 0).expect("encode");
        let loaded = decode_mixer_section(&section).expect("decode");
        let node = loaded.node(ChannelId::Lc(track_lc)).expect("track lc");
        assert_eq!(node.strip.gain, 0.25);
        assert_eq!(node.output, Some(ChannelId::Lc(audio_lc)));
        assert!(node.freeze.is_some());
        assert_eq!(node.automation.len(), 1);
        assert!(loaded.node(ChannelId::Lc(audio_lc)).is_some());
    }

    #[test]
    fn ap_node_roundtrips() {
        let mut mixer = MixerParams::default();
        mixer.ensure_len();
        assert!(mixer.ensure_ap(3), "ensure_ap creates group");
        assert!(mixer.ap(yinhe_types::ApGroupId(3)).is_some());
        let ap = ChannelId::Ap(yinhe_types::ApChannelId::new(yinhe_types::ApGroupId(3), 0));
        mixer.node_mut(ap).expect("ap node").strip.gain = 0.5;
        let section = encode_mixer_section(&mixer, 0).expect("encode");
        let loaded = decode_mixer_section(&section).expect("decode");
        assert_eq!(loaded.node(ap).expect("ap node").strip.gain, 0.5);
        assert!(loaded.ap(yinhe_types::ApGroupId(3)).is_some());
    }

    #[test]
    fn ensure_len_has_no_bulk_midi_lcs() {
        let mut mixer = MixerParams::default();
        mixer.ensure_len();
        // 没有 AP/每轨 LC/音频轨时，不应再预建 256 条 MIDI 共享 LC。
        assert!(
            !mixer
                .nodes()
                .any(|node| matches!(node.source, ChannelSource::Track(_)))
        );
        assert!(mixer.nodes().all(|node| node.id != ChannelId::Master));
    }

    #[test]
    fn legacy_v10_solo_migrates_to_mute_bits() {
        let mut mixer = MixerParams::default();
        mixer.ensure_len();
        mixer.ensure_ap(0);
        let ap = ChannelId::Ap(yinhe_types::ApChannelId::new(yinhe_types::ApGroupId(0), 0));
        let lc = mixer.add_track_lc(0);
        let lc_id = ChannelId::Lc(lc);
        // 旧语义：ap soloed（压过自身 mute），lc 非 solo 被静音。
        let to_legacy = |node: &yinhe_mixer::MixerNode, mute: bool, solo: bool| LegacyMixerNode {
            id: node.id,
            source: node.source,
            strip: LegacyStripParams {
                gain: node.strip.gain,
                pan: node.strip.pan,
                mute,
                solo,
            },
            inserts: node.inserts.clone(),
            output: node.output,
            automation: node.automation.clone(),
            freeze: node.freeze.clone(),
        };
        let nodes = mixer
            .nodes
            .iter()
            .map(|n| {
                let solo = n.id == ap;
                to_legacy(n, n.id == lc_id, solo)
            })
            .collect();
        let master = to_legacy(&mixer.master, false, false);
        let legacy = LegacyMixerParams {
            racks: mixer.racks.clone(),
            aps: mixer.aps.clone(),
            channel_sends: mixer.channel_sends.clone(),
            nodes,
            master,
            next_instrument_uid: mixer.next_instrument_uid,
            next_lc_id: mixer.next_lc_id,
        };
        let payload = crate::codec::serialize_postcard(&legacy).expect("encode legacy");
        let section = crate::codec::encode_versioned_section(10, &payload, 0).expect("section");
        let loaded = decode_mixer_section(&section).expect("decode legacy");
        let ap_node = loaded.node(ap).expect("ap");
        let lc_node = loaded.node(lc_id).expect("lc");
        assert!(!ap_node.strip.mute, "原 solo 通道发声");
        assert!(lc_node.strip.mute, "原非 solo 通道静音（压过原 mute）");
    }
}

/// 工作区往返：插件配置、state、insert 链在混音段编解码后必须完整保留。
#[test]
fn plugin_config_and_state_survive_mixer_section() {
    use yinhe_types::ChannelId;
    let mut mixer = MixerParams::default();
    mixer.ensure_len();
    let insert = yinhe_mixer::InsertRef {
        uid: 42,
        plugin_path: "/tmp/demo.clap".into(),
        plugin_id: "com.example.demo".into(),
        name: "Demo".into(),
        format: yinhe_mixer::PluginFormat::Clap,
        bypassed: false,
        state: Some(vec![1, 2, 3, 4]),
    };
    mixer.racks[3].instruments.push(insert.clone());
    let lc = mixer.add_track_lc(0);
    mixer
        .node_mut(ChannelId::Lc(lc))
        .expect("track lc")
        .inserts
        .push(insert.clone());
    mixer.master.inserts.push(insert.clone());

    let section = encode_mixer_section(&mixer, 0).expect("encode");
    let loaded = decode_mixer_section(&section).expect("decode");

    assert_eq!(loaded.racks[3].instruments, vec![insert.clone()]);
    assert_eq!(
        loaded.node(ChannelId::Lc(lc)).expect("track lc").inserts,
        vec![insert.clone()]
    );
    assert_eq!(loaded.master.inserts, vec![insert.clone()]);
    assert_eq!(
        loaded.racks[3].instruments[0].state.as_deref(),
        Some(&[1, 2, 3, 4][..])
    );
}
