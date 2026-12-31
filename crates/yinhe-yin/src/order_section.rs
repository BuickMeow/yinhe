//! 稀疏同 tick 秩序段（`.yin` 可选第 9 段）编解码。
//!
//! 仅当存在偏离默认同 tick 顺序的轨道记录时才写段，无记录工程保持旧字节布局。
//! 段内格式：version u32 LE + zstd(postcard payload)。按轨道 UUID 关联，
//! 防止轨道重排/索引变化把秩序记录挂到错误轨道。

use std::io::Cursor;

use serde::{Deserialize, Serialize};

use yinhe_core::{TickOrder, YinModel};

use crate::codec::{deserialize_postcard, encode_versioned_section, serialize_postcard};
use crate::error::YinError;

const ORDER_SECTION_VERSION: u32 = 2;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TrackOrderPayload {
    pub(crate) uuid: String,
    pub(crate) orders: Vec<TickOrder>,
}

pub(crate) fn encode_order_section(
    model: &YinModel,
    level: i32,
) -> Result<Option<Vec<u8>>, YinError> {
    let tracks: Vec<TrackOrderPayload> = model
        .tracks
        .iter()
        .filter(|t| !t.tick_orders.is_empty())
        .map(|t| TrackOrderPayload {
            uuid: t.uuid.clone(),
            orders: t.tick_orders.clone(),
        })
        .collect();
    if tracks.is_empty() {
        return Ok(None);
    }
    let raw = serialize_postcard(&tracks)?;
    Ok(Some(encode_versioned_section(
        ORDER_SECTION_VERSION,
        &raw,
        level,
    )?))
}

pub(crate) fn decode_order_section(section: &[u8]) -> Result<Vec<TrackOrderPayload>, String> {
    if section.len() < 4 {
        return Err("秩序段过短".to_string());
    }
    let version = u32::from_le_bytes(
        section[..4]
            .try_into()
            .map_err(|_| "秩序段版本头无效".to_string())?,
    );
    // v1（M6 前）不含 SysEx token，postcard 枚举前缀兼容；v2 增加 SysEx token。
    if !(1..=ORDER_SECTION_VERSION).contains(&version) {
        return Err(format!(
            "秩序段版本 {version} 不受支持（当前 {ORDER_SECTION_VERSION}）"
        ));
    }
    let payload =
        zstd::decode_all(Cursor::new(&section[4..])).map_err(|e| format!("秩序段解压失败: {e}"))?;
    deserialize_postcard::<Vec<TrackOrderPayload>>(&payload)
        .map_err(|e| format!("秩序段解析失败: {e}"))
}

/// 把段内容按 UUID 写回轨道；未匹配的旧 UUID 记录忽略，不污染其他轨道。
pub(crate) fn apply_order_section(
    tracks: &mut [std::sync::Arc<yinhe_core::TrackData>],
    payload: &[TrackOrderPayload],
) {
    for track in tracks.iter_mut() {
        if let Some(found) = payload.iter().find(|p| p.uuid == track.uuid) {
            std::sync::Arc::make_mut(track).tick_orders = found.orders.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_section_roundtrips_by_uuid_and_empty_writes_none() {
        let mut model = YinModel::default();
        assert!(encode_order_section(&model, 3).unwrap().is_none());

        let mut track = yinhe_core::TrackData::new(0, 0);
        track.uuid = "track-uuid-1".into();
        track.tick_orders = vec![
            TickOrder {
                tick: 10,
                aux: vec![yinhe_core::OrderedAux {
                    notes_before: 1,
                    event: yinhe_core::OrderAux::Cc {
                        controller: 32,
                        ordinal: 0,
                    },
                }],
                notes: vec![11, 12],
            },
            TickOrder {
                tick: 20,
                aux: vec![yinhe_core::OrderedAux {
                    notes_before: 0,
                    event: yinhe_core::OrderAux::ProgramChange { ordinal: 0 },
                }],
                notes: Vec::new(),
            },
        ];
        model.tracks = vec![std::sync::Arc::new(track)];
        let section = encode_order_section(&model, 3).unwrap().unwrap();
        let decoded = decode_order_section(&section).unwrap();
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].uuid, "track-uuid-1");
        assert_eq!(decoded[0].orders, model.tracks[0].tick_orders);

        // UUID 不匹配不写入任何轨道。
        let mut other = yinhe_core::TrackData::new(0, 0);
        other.uuid = "other".into();
        let mut tracks = vec![std::sync::Arc::new(other)];
        apply_order_section(&mut tracks, &decoded);
        assert!(tracks[0].tick_orders.is_empty());
    }

    #[test]
    fn order_section_decodes_v1_and_roundtrips_sysex_token_v2() {
        let old = vec![TrackOrderPayload {
            uuid: "u1".into(),
            orders: vec![TickOrder {
                tick: 5,
                aux: vec![yinhe_core::OrderedAux {
                    notes_before: 0,
                    event: yinhe_core::OrderAux::Cc {
                        controller: 74,
                        ordinal: 0,
                    },
                }],
                notes: Vec::new(),
            }],
        }];
        let raw = serialize_postcard(&old).unwrap();
        let v1 = encode_versioned_section(1, &raw, 1).unwrap();
        assert_eq!(decode_order_section(&v1).unwrap(), old);

        let mut model = YinModel::default();
        let mut track = yinhe_core::TrackData::new(0, 0);
        track.uuid = "u2".into();
        track.tick_orders = vec![TickOrder {
            tick: 0,
            aux: vec![
                yinhe_core::OrderedAux {
                    notes_before: 0,
                    event: yinhe_core::OrderAux::Cc {
                        controller: 74,
                        ordinal: 0,
                    },
                },
                yinhe_core::OrderedAux {
                    notes_before: 0,
                    event: yinhe_core::OrderAux::SysEx { ordinal: 0 },
                },
            ],
            notes: Vec::new(),
        }];
        model.tracks = vec![std::sync::Arc::new(track)];
        let v2 = encode_order_section(&model, 1).unwrap().unwrap();
        assert_eq!(
            u32::from_le_bytes(v2[..4].try_into().unwrap()),
            ORDER_SECTION_VERSION
        );
        let back = decode_order_section(&v2).unwrap();
        assert_eq!(back[0].orders, model.tracks[0].tick_orders);
    }
}
