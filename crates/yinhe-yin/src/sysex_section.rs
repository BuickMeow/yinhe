//! SysEx 段（`.yin` 可选第 8 段）编解码。
//!
//! 段内格式：version u32 LE + zstd(postcard payload)。没有任何 SysEx 时不写段，
//! 保持无 SysEx 工程的字节布局与旧版本完全一致。

use std::io::Cursor;

use yinhe_core::{SysexEvent, YinModel};

use crate::codec::{deserialize_postcard, encode_versioned_section, serialize_postcard};
use crate::error::YinError;

const SYSEX_SECTION_VERSION: u32 = 1;

pub(crate) fn encode_sysex_section(
    model: &YinModel,
    level: i32,
) -> Result<Option<Vec<u8>>, YinError> {
    if model.sysex_events.is_empty() {
        return Ok(None);
    }
    let raw = serialize_postcard(&model.sysex_events)?;
    Ok(Some(encode_versioned_section(
        SYSEX_SECTION_VERSION,
        &raw,
        level,
    )?))
}

pub(crate) fn decode_sysex_section(section: &[u8]) -> Result<Vec<SysexEvent>, String> {
    if section.len() < 4 {
        return Err("SysEx 段过短".to_string());
    }
    let version = u32::from_le_bytes(
        section[..4]
            .try_into()
            .map_err(|_| "SysEx 段版本头无效".to_string())?,
    );
    if version != SYSEX_SECTION_VERSION {
        return Err(format!(
            "SysEx 段版本 {version} 不受支持（当前 {SYSEX_SECTION_VERSION}）"
        ));
    }
    let payload = zstd::decode_all(Cursor::new(&section[4..]))
        .map_err(|e| format!("SysEx 段解压失败: {e}"))?;
    deserialize_postcard::<Vec<SysexEvent>>(&payload).map_err(|e| format!("SysEx 段解析失败: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yin_save_load_roundtrip_and_legacy_compatibility() {
        let mut model = yinhe_core::YinModel::default();
        assert!(encode_sysex_section(&model, 3).unwrap().is_none());

        model.sysex_events = vec![
            SysexEvent {
                tick: 0,
                track: 0,
                status: 0xF0,
                data: vec![0x7E, 0x7F, 0x09, 0x01, 0xF7],
                id: 1,
            },
            SysexEvent {
                tick: 960,
                track: 0,
                status: 0xF0,
                data: vec![0x55, 0xAA, 0x12, 0xF7], // 未知厂商字节
                id: 2,
            },
        ];
        model.next_sysex_id = 3;
        let bytes = crate::save_yin_bytes(&model).expect("save yin with sysex");
        let loaded = crate::load_yin_bytes(&bytes).expect("load yin with sysex");
        assert_eq!(
            loaded.sysex_events, model.sysex_events,
            "保存重开逐字段保留 SysEx 内容与归属"
        );

        // 截掉末尾第 8 段（4 字节长度前缀 + 段数据），模拟旧版本读取器只读前 7 段：
        // 工程必须照常打开，其余字段不受影响，SysEx 为空。
        let section = encode_sysex_section(&model, 3).unwrap().unwrap();
        let tail_len = 4 + section.len();
        assert!(bytes.len() > tail_len);
        assert_eq!(
            &bytes[bytes.len() - tail_len..bytes.len() - tail_len + 4],
            &(section.len() as u32).to_le_bytes()
        );
        let legacy_view = &bytes[..bytes.len() - tail_len];
        let legacy_loaded = crate::load_yin_bytes(legacy_view).expect("旧版布局应可正常加载");
        assert!(
            legacy_loaded.sysex_events.is_empty(),
            "无第 8 段时 SysEx 为空"
        );

        // 无 SysEx 模型保存后加载为空
        let empty_bytes = crate::save_yin_bytes(&yinhe_core::YinModel::default()).unwrap();
        assert!(
            crate::load_yin_bytes(&empty_bytes)
                .unwrap()
                .sysex_events
                .is_empty()
        );
    }

    /// id 不落盘：段仍是 v1 的 4 字段结构，旧读写器可逐字节解码。
    #[test]
    fn sysex_section_wire_format_stays_v1_without_session_ids() {
        #[derive(serde::Deserialize)]
        struct OldSysexEvent {
            tick: u32,
            track: u16,
            status: u8,
            data: Vec<u8>,
        }
        let model = yinhe_core::YinModel {
            sysex_events: vec![SysexEvent {
                tick: 7,
                track: 0,
                status: 0xF7,
                data: vec![0x80, 0xFF, 0x00],
                id: 42,
            }],
            ..Default::default()
        };
        let section = encode_sysex_section(&model, 3).unwrap().unwrap();
        assert_eq!(&section[..4], &1u32.to_le_bytes());
        let payload = zstd::decode_all(Cursor::new(&section[4..])).unwrap();
        let old: Vec<OldSysexEvent> = postcard::from_bytes(&payload).expect("旧 v1 结构可解码");
        assert_eq!(old.len(), 1);
        assert_eq!((old[0].tick, old[0].track, old[0].status), (7, 0, 0xF7));
        assert_eq!(old[0].data, vec![0x80, 0xFF, 0x00]);
    }
}
