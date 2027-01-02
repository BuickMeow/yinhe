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

const MIRINAE_SECTION_VERSION: u32 = 2;
/// v1：未包含网格与力度渐变字段的区域结构。
const MIRINAE_SECTION_VERSION_LEGACY: u32 = 1;

#[derive(Serialize, Deserialize)]
pub(crate) struct MirinaePayload {
    /// 区域按 RegionId 升序保存（BTreeMap 遍历顺序）。
    pub(crate) regions: Vec<MirinaeRegion>,
    /// 保存时分配器的下一个值；加载时仍会按最大 id 兜底推进。
    pub(crate) next_region_id: u32,
}

/// v1 旧区域记录（字段顺序必须与旧 `MirinaeRegion` 一致）。
#[derive(Serialize, Deserialize)]
struct LegacyMirinaeRegionV1 {
    id: yinhe_types::RegionId,
    track: u16,
    geometry: yinhe_types::Region,
    #[serde(default)]
    links: Vec<yinhe_types::EdgeLink>,
    velocity: u8,
    generator_version: u16,
}

#[derive(Serialize, Deserialize)]
struct LegacyMirinaePayloadV1 {
    regions: Vec<LegacyMirinaeRegionV1>,
    next_region_id: u32,
}

impl From<LegacyMirinaeRegionV1> for MirinaeRegion {
    fn from(old: LegacyMirinaeRegionV1) -> Self {
        Self {
            id: old.id,
            track: old.track,
            geometry: old.geometry,
            links: old.links,
            velocity: old.velocity,
            generator_version: old.generator_version,
            grid: None,
            velocity_gradient: yinhe_types::VelocityGradient::Fixed,
        }
    }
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

/// 解码区域段。版本不符或损坏时返回原因，由加载层标记禁止覆盖原工程。
pub(crate) fn decode_mirinae_section(section: &[u8]) -> Result<MirinaePayload, String> {
    if section.len() < 4 {
        return Err("区域段过短".to_string());
    }
    let version = u32::from_le_bytes(
        section[..4]
            .try_into()
            .map_err(|_| "区域段版本头无效".to_string())?,
    );
    if version != MIRINAE_SECTION_VERSION && version != MIRINAE_SECTION_VERSION_LEGACY {
        return Err(format!(
            "区域段版本 {version} 不受支持（当前 {MIRINAE_SECTION_VERSION}）"
        ));
    }
    let payload =
        zstd::decode_all(Cursor::new(&section[4..])).map_err(|e| format!("区域段解压失败: {e}"))?;
    if version == MIRINAE_SECTION_VERSION_LEGACY {
        let legacy = deserialize_postcard::<LegacyMirinaePayloadV1>(&payload)
            .map_err(|e| format!("区域段解析失败: {e}"))?;
        return Ok(MirinaePayload {
            regions: legacy.regions.into_iter().map(Into::into).collect(),
            next_region_id: legacy.next_region_id,
        });
    }
    deserialize_postcard::<MirinaePayload>(&payload).map_err(|e| format!("区域段解析失败: {e}"))
}

pub(crate) fn apply_mirinae_payload(
    model: &mut YinModel,
    payload: MirinaePayload,
) -> Result<bool, String> {
    // 先完整校验整段，再一次性安装；任何错误都不得把部分区域写进模型
    // （否则会出现半加载且派生视图未构建的中间状态）。
    let mut seen = std::collections::HashSet::with_capacity(payload.regions.len());
    for region in &payload.regions {
        if region.id == yinhe_types::RegionId::UNASSIGNED {
            return Err("区域段包含未分配 id 的区域".to_string());
        }
        if !region.generator_is_current() {
            return Err(format!(
                "区域 {} 的生成版本 {} 不受支持（当前 {}）",
                region.id.0,
                region.generator_version,
                yinhe_types::MIRINAE_GENERATOR_VERSION
            ));
        }
        if !seen.insert(region.id) || model.regions.contains_key(&region.id) {
            return Err(format!("区域段包含重复 id: {}", region.id.0));
        }
    }
    if payload.regions.is_empty() {
        return Ok(false);
    }
    for region in payload.regions {
        model.regions.insert(region.id, region);
    }
    if payload.next_region_id >= 1 {
        model.next_region_id = model.next_region_id.max(payload.next_region_id);
    }
    model.sync_next_region_id();
    model.bump_region_revision();
    model.rebuild_region_stats();
    Ok(true)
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
        assert!(apply_mirinae_payload(&mut loaded, payload).unwrap());
        assert_eq!(loaded.regions.len(), 1);
        let r = loaded.region(RegionId(7)).unwrap();
        assert_eq!(r.track, 2);
        assert_eq!(r.note_slots(480).len(), 5);
        assert_eq!(loaded.next_region_id, 8);
    }

    #[test]
    fn section_roundtrip_preserves_grid_and_velocity_gradient() {
        let mut model = sample_model();
        let ppq = model.meta.ppq;
        let geometry = model.region(RegionId(7)).unwrap().geometry.clone();
        let r = model.region_mut(RegionId(7)).unwrap();
        r.grid = Some(yinhe_types::RegionGrid::new(
            60,
            yinhe_types::RegionGridAlign::RowStart,
            0.5,
        ));
        r.velocity_gradient = yinhe_types::VelocityGradient::Linear {
            start_velocity: 32,
            end_velocity: 127,
            start_tick: 0.0,
            start_key: 60.0,
            end_tick: 480.0,
            end_key: 64.0,
        };
        let grid = r.grid;
        let gradient = r.velocity_gradient.clone();
        let generated_before = r.generated_notes(ppq);
        let bytes = encode_mirinae_section(&model, 3).unwrap().unwrap();
        let payload = decode_mirinae_section(&bytes).unwrap();
        let loaded = &payload.regions[0];
        assert_eq!(loaded.id, RegionId(7));
        assert_eq!(loaded.track, 2);
        assert_eq!(loaded.geometry, geometry);
        assert_eq!(loaded.velocity, 100);
        assert_eq!(loaded.grid, grid);
        assert_eq!(loaded.velocity_gradient, gradient);

        // 应用回模型（保存副本重开路径）：身份/参数/轮廓/生成内容逐项一致。
        let mut reopened = YinModel::default();
        assert!(apply_mirinae_payload(&mut reopened, payload).unwrap());
        let region = reopened.region(RegionId(7)).unwrap();
        assert_eq!(region.id, RegionId(7));
        assert_eq!(region.track, 2);
        assert_eq!(region.geometry, geometry);
        assert_eq!(region.velocity, 100);
        assert_eq!(region.grid, grid);
        assert_eq!(region.velocity_gradient, gradient);
        assert_eq!(region.generated_notes(reopened.meta.ppq), generated_before);
    }

    #[test]
    fn empty_regions_write_no_section() {
        let model = YinModel::default();
        assert!(encode_mirinae_section(&model, 3).unwrap().is_none());
    }

    #[test]
    fn invalid_payload_does_not_partially_install_regions() {
        let geometry = Region::swept_line((0.0, 60.0), (480.0, 64.0), 120.0);
        let first = MirinaeRegion::new(RegionId(7), 2, geometry.clone(), 100);
        let mut duplicate = MirinaeRegion::new(RegionId(7), 2, geometry.clone(), 80);
        duplicate.velocity = 80;

        let mut model = YinModel::default();
        let payload = MirinaePayload {
            regions: vec![first.clone(), duplicate],
            next_region_id: 99,
        };
        let err = apply_mirinae_payload(&mut model, payload).unwrap_err();
        assert!(err.contains("重复 id"), "err={err}");
        assert!(model.regions.is_empty(), "重复 id 不得留下部分区域");
        assert_eq!(model.next_region_id, 1);
        assert_eq!(model.region_revision, 0);
        assert!(model.region_active_keys.iter().all(|&active| !active));

        // 已存在模型区域冲突：同样整段拒绝，不插入前面的新区域。
        model.regions.insert(RegionId(5), first.clone());
        model.sync_next_region_id();
        let mut fresh = MirinaeRegion::new(RegionId(8), 2, geometry, 90);
        fresh.velocity = 90;
        let mut conflict = MirinaeRegion::new(RegionId(5), 2, fresh.geometry.clone(), 70);
        conflict.velocity = 70;
        let payload = MirinaePayload {
            regions: vec![fresh.clone(), conflict],
            next_region_id: 50,
        };
        let err = apply_mirinae_payload(&mut model, payload).unwrap_err();
        assert!(err.contains("重复 id"), "err={err}");
        assert!(!model.regions.contains_key(&RegionId(8)));
        assert_eq!(model.regions.len(), 1);
        assert_eq!(model.next_region_id, 6);

        // 不支持的生成版本也整段拒绝。
        let mut v2 = MirinaeRegion::new(RegionId(9), 2, fresh.geometry.clone(), 90);
        v2.generator_version = yinhe_types::MIRINAE_GENERATOR_VERSION + 1;
        let payload = MirinaePayload {
            regions: vec![fresh, v2],
            next_region_id: 10,
        };
        let err = apply_mirinae_payload(&mut model, payload).unwrap_err();
        assert!(err.contains("生成版本"), "err={err}");
        assert!(!model.regions.contains_key(&RegionId(8)));
        assert!(!model.regions.contains_key(&RegionId(9)));
        assert_eq!(model.regions.len(), 1);
    }

    #[test]
    fn legacy_v1_section_loads_with_fixed_velocity_and_no_grid() {
        let geometry = Region::swept_line((0.0, 60.0), (480.0, 64.0), 120.0);
        let legacy = LegacyMirinaePayloadV1 {
            regions: vec![LegacyMirinaeRegionV1 {
                id: RegionId(4),
                track: 1,
                geometry: geometry.clone(),
                links: Vec::new(),
                velocity: 77,
                generator_version: yinhe_types::MIRINAE_GENERATOR_VERSION,
            }],
            next_region_id: 8,
        };
        let raw = serialize_postcard(&legacy).unwrap();
        let section =
            crate::codec::encode_versioned_section(MIRINAE_SECTION_VERSION_LEGACY, &raw, 0)
                .unwrap();
        let payload = decode_mirinae_section(&section).expect("旧 v1 区域段应可读");
        assert_eq!(payload.regions.len(), 1);
        let region = &payload.regions[0];
        assert_eq!(region.id, RegionId(4));
        assert_eq!(region.velocity, 77);
        assert!(region.grid.is_none());
        assert_eq!(
            region.velocity_gradient,
            yinhe_types::VelocityGradient::Fixed
        );
        assert_eq!(region.geometry, geometry);
        assert_eq!(payload.next_region_id, 8);
    }

    #[test]
    fn bad_version_or_damaged_section_returns_error() {
        assert!(decode_mirinae_section(&999u32.to_le_bytes()).is_err());
        let mut damaged = 1u32.to_le_bytes().to_vec();
        damaged.extend_from_slice(&[0, 1, 2]);
        assert!(decode_mirinae_section(&damaged).is_err());
    }
}
