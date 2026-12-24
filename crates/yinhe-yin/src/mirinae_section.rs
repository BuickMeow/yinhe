//! MIRINAE 区域段（.yin 可选第 7 段 / 0-based 段 6）编解码。
//!
//! 段内格式：version u32 LE + zstd(postcard payload)。没有任何区域时不写段，
//! 保持不含区域工程的旧文件布局。

use std::io::Cursor;

use serde::{Deserialize, Serialize};

use yinhe_core::YinModel;
use yinhe_types::MirinaeRegion;

use crate::codec::{deserialize_postcard, encode_versioned_section, serialize_postcard};
use crate::error::YinError;

const MIRINAE_SECTION_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
pub(crate) struct MirinaePayload {
    /// 区域按 RegionId 升序保存（BTreeMap 遍历顺序）。
    pub(crate) regions: Vec<MirinaeRegion>,
    /// 保存时分配器的下一个值；加载时仍会按最大 id 兜底推进。
    pub(crate) next_region_id: u32,
}

/// 编码区域段；无区域时返回 None。
pub(crate) fn encode_mirinae_section(
    model: &YinModel,
    level: i32,
) -> Result<Option<Vec<u8>>, YinError> {
    if model.regions.is_empty() {
        return Ok(None);
    }
    let payload = MirinaePayload {
        regions: model.regions.values().cloned().collect(),
        next_region_id: model.next_region_id,
    };
    let raw = serialize_postcard(&payload)?;
    Ok(Some(encode_versioned_section(
        MIRINAE_SECTION_VERSION,
        &raw,
        level,
    )?))
}

/// 解码区域段。版本不符或损坏时记日志并返回 None，不阻断工程本体加载。
pub(crate) fn decode_mirinae_section(section: &[u8]) -> Option<MirinaePayload> {
    if section.len() < 4 {
        return None;
    }
    let version = u32::from_le_bytes(match section[..4].try_into() {
        Ok(v) => v,
        Err(_) => return None,
    });
    if version != MIRINAE_SECTION_VERSION {
        tracing::warn!("MIRINAE 区域段版本 {version} 不受支持，忽略区域对象");
        return None;
    }
    let payload = match zstd::decode_all(Cursor::new(&section[4..])) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!("MIRINAE 区域段解压失败，忽略区域对象: {e}");
            return None;
        }
    };
    match deserialize_postcard::<MirinaePayload>(&payload) {
        Ok(p) => Some(p),
        Err(e) => {
            tracing::warn!("MIRINAE 区域段解析失败，忽略区域对象: {e}");
            None
        }
    }
}

pub(crate) fn apply_mirinae_payload(model: &mut YinModel, payload: MirinaePayload) -> bool {
    let mut changed = false;
    for region in payload.regions {
        if region.id == yinhe_types::RegionId::UNASSIGNED {
            tracing::warn!("忽略未分配 id 的 MIRINAE 区域");
            continue;
        }
        if model.regions.contains_key(&region.id) {
            tracing::warn!("忽略重复 id 的 MIRINAE 区域: {}", region.id.0);
            continue;
        }
        model.regions.insert(region.id, region);
        changed = true;
    }
    if payload.next_region_id >= 1 {
        model.next_region_id = model.next_region_id.max(payload.next_region_id);
    }
    model.sync_next_region_id();
    model.bump_region_revision();
    model.rebuild_region_views();
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use yinhe_types::{Region, RegionId};

    fn sample_model() -> YinModel {
        let mut model = YinModel::default();
        let geometry = Region::swept_line((0.0, 60.0), (480.0, 64.0), 120.0);
        let region = MirinaeRegion::new(RegionId(7), 2, geometry, 100);
        model.regions.insert(region.id, region);
        model.sync_next_region_id();
        model
    }

    #[test]
    fn section_roundtrip_preserves_region_and_allocator() {
        let model = sample_model();
        let bytes = encode_mirinae_section(&model, 3)
            .unwrap()
            .expect("有区域应写段");
        let payload = decode_mirinae_section(&bytes).expect("应能解码");
        let mut loaded = YinModel::default();
        assert!(apply_mirinae_payload(&mut loaded, payload));
        assert_eq!(loaded.regions.len(), 1);
        let r = loaded.region(RegionId(7)).unwrap();
        assert_eq!(r.track, 2);
        assert_eq!(r.note_slots(480).len(), 5);
        assert_eq!(loaded.next_region_id, 8);
    }

    #[test]
    fn empty_regions_write_no_section() {
        let model = YinModel::default();
        assert!(encode_mirinae_section(&model, 3).unwrap().is_none());
    }

    #[test]
    fn bad_version_or_damaged_section_returns_none() {
        assert!(decode_mirinae_section(&999u32.to_le_bytes()).is_none());
        let mut damaged = 1u32.to_le_bytes().to_vec();
        damaged.extend_from_slice(&[0, 1, 2]);
        assert!(decode_mirinae_section(&damaged).is_none());
    }
}
