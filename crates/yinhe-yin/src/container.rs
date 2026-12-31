//! Container framing: header + length-prefixed sections.
//!
//! 固定 3 段（project.json / mapping.json / data）+ 可选段按位置顺序识别
//! （mixer / audio / cover / regions / sysex，老文件没有，按尾部剩余字节惰性识别）。

use crate::error::YinError;
use crate::{MAGIC, VERSION, version_readable};

/// Byte sections of a .yin file (without the outer header).
pub(crate) struct Sections {
    pub project_json: Vec<u8>,
    pub mapping_json: Vec<u8>,
    pub data: Vec<u8>,
    /// 可选第 4 段：混音台参数（postcard + zstd）。
    pub mixer: Option<Vec<u8>>,
    /// 可选第 5 段：音频素材（内嵌原始文件字节，postcard + zstd）。
    pub audio: Option<Vec<u8>>,
    /// 可选第 6 段：工程最终封面（原始图片字节）。
    pub cover: Option<Vec<u8>>,
    /// 可选第 7 段：永久 MIRINAE 区域对象（version u32 + zstd(postcard)）。
    pub regions: Option<Vec<u8>>,
    /// 区域段存在但被截断/无法读取的原因（与“没有区域段”严格区分）。
    pub regions_error: Option<String>,
    /// 可选第 8 段：原始 SysEx 列表（version u32 + zstd(postcard)）。
    pub sysex: Option<Vec<u8>>,
    /// 可选第 9 段：稀疏同 tick 秩序记录（version u32 + zstd(postcard)）。
    /// 旧读取器读完第 8 段即停止，会忽略该尾部；新读取器据此恢复排序。
    pub orders: Option<Vec<u8>>,
}

/// Pack header + sections into the final byte buffer.
pub(crate) fn pack(sections: Sections) -> Vec<u8> {
    // 段序由位置隐含（无段 id）。任意可选段缺失但其后的段存在时，必须写
    // 长度为 0 的占位，否则读取侧会把后一段当作前一段。
    let tail = [
        sections.mixer.as_ref(),
        sections.audio.as_ref(),
        sections.cover.as_ref(),
        sections.regions.as_ref(),
        sections.sysex.as_ref(),
        sections.orders.as_ref(),
    ];
    let last_optional = tail.iter().rposition(|s| s.is_some());
    let tail_bytes: usize = match last_optional {
        Some(last) => tail[..=last]
            .iter()
            .map(|s| 4 + s.map_or(0, |v| v.len()))
            .sum(),
        None => 0,
    };
    let total = 4
        + 2
        + 4
        + sections.project_json.len()
        + 4
        + sections.mapping_json.len()
        + 4
        + sections.data.len()
        + tail_bytes;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&(sections.project_json.len() as u32).to_le_bytes());
    out.extend_from_slice(&sections.project_json);
    out.extend_from_slice(&(sections.mapping_json.len() as u32).to_le_bytes());
    out.extend_from_slice(&sections.mapping_json);
    out.extend_from_slice(&(sections.data.len() as u32).to_le_bytes());
    out.extend_from_slice(&sections.data);
    if let Some(last) = last_optional {
        for slot in &tail[..=last] {
            match slot {
                Some(payload) => {
                    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
                    out.extend_from_slice(payload);
                }
                None => out.extend_from_slice(&0u32.to_le_bytes()),
            }
        }
    }
    out
}

/// Parse header + extract the three sections from a .yin byte buffer.
pub(crate) fn unpack(bytes: &[u8]) -> Result<(u16, Sections), YinError> {
    let mut cur = Cursor::new(bytes);
    let magic = cur.take(4)?;
    if magic != MAGIC {
        return Err(YinError::BadMagic);
    }
    let version = cur.read_u16()?;
    if !version_readable(version) {
        return Err(YinError::BadVersion(version));
    }
    let project_len = cur.read_u32()? as usize;
    let project_json = cur.take(project_len)?.to_vec();
    let mapping_len = cur.read_u32()? as usize;
    let mapping_json = cur.take(mapping_len)?.to_vec();
    let data_len = cur.read_u32()? as usize;
    let data = cur.take(data_len)?.to_vec();
    // 可选第 4 段：尾部还有字节 → 混音台参数段；没有 → 老文件。
    //
    // 可选段不能阻断工程本体：旧版本/中断保存/传输被截断时，尾部可能只剩
    // 半个 mixer/audio 段。旧实现这里直接 `?`，会让整个 9.69M 音符工程
    // 报 "Truncated" 而打不开。混音段损坏时放弃后续音频段；音频段损坏
    // 只记警告，音符/工程照常加载。
    let mut optional_damaged = false;
    let mixer = if cur.pos < bytes.len() {
        match cur
            .read_u32()
            .and_then(|len| cur.take(len as usize).map(|b| b.to_vec()))
        {
            Ok(v) if !v.is_empty() => Some(v),
            Ok(_) => None,
            Err(e) => {
                tracing::warn!("混音段损坏，忽略：{e}");
                optional_damaged = true;
                None
            }
        }
    } else {
        None
    };
    // 可选第 5 段：混音段之后还有字节 → 音频素材段。
    let audio = if !optional_damaged && cur.pos < bytes.len() {
        match cur
            .read_u32()
            .and_then(|len| cur.take(len as usize).map(|b| b.to_vec()))
        {
            Ok(v) if !v.is_empty() => Some(v),
            Ok(_) => None,
            Err(e) => {
                tracing::warn!("音频段损坏/被截断，忽略：{e}");
                optional_damaged = true;
                None
            }
        }
    } else {
        None
    };
    // 可选第 6 段：音频段之后还有字节 → 封面段。
    let cover = if !optional_damaged && cur.pos < bytes.len() {
        match cur
            .read_u32()
            .and_then(|len| cur.take(len as usize).map(|b| b.to_vec()))
        {
            Ok(v) if !v.is_empty() => Some(v),
            Ok(_) => None,
            Err(e) => {
                tracing::warn!("封面段损坏/被截断，忽略：{e}");
                optional_damaged = true;
                None
            }
        }
    } else {
        None
    };
    // 可选第 7 段：封面段之后还有字节 → MIRINAE 区域段。
    let mut regions_error = None;
    let regions = if !optional_damaged && cur.pos < bytes.len() {
        match cur
            .read_u32()
            .and_then(|len| cur.take(len as usize).map(|b| b.to_vec()))
        {
            Ok(v) if !v.is_empty() => Some(v),
            Ok(_) => None,
            Err(e) => {
                tracing::warn!("MIRINAE 区域段损坏/被截断：{e}");
                regions_error = Some(format!("区域段损坏/被截断: {e}"));
                None
            }
        }
    } else {
        None
    };
    // v12 起尾部可能带区域段；前序可选段损坏时无法确认区域段是否存在/完整，
    // 必须进入受保护恢复流程，否则损坏的前序段会导致跳过区域段后被允许覆盖保存。
    if optional_damaged && version >= 12 && regions_error.is_none() {
        regions_error =
            Some("区域段之前的前序可选段损坏，无法确认 MIRINAE 区域数据完整性".to_string());
    }
    // 可选第 8 段：SysEx。位于区域段之后，自身缺失或损坏不影响前序区域段的完整性判定；
    // 旧版读取器读完前 7 段即返回，不会把多出的尾部当作错误或数据损坏。
    let sysex = if !optional_damaged && cur.pos < bytes.len() {
        match cur
            .read_u32()
            .and_then(|len| cur.take(len as usize).map(|b| b.to_vec()))
        {
            Ok(v) if !v.is_empty() => Some(v),
            Ok(_) => None,
            Err(e) => {
                tracing::warn!("SysEx 段损坏/被截断，忽略：{e}");
                None
            }
        }
    } else {
        None
    };
    // 可选第 9 段：稀疏同 tick 秩序记录。位于 SysEx 之后，损坏只忽略排序记录，
    // 不污染工程本体与已读出的 SysEx。
    let orders = if !optional_damaged && cur.pos < bytes.len() {
        match cur
            .read_u32()
            .and_then(|len| cur.take(len as usize).map(|b| b.to_vec()))
        {
            Ok(v) if !v.is_empty() => Some(v),
            Ok(_) => None,
            Err(e) => {
                tracing::warn!("秩序段损坏/被截断，忽略：{e}");
                None
            }
        }
    } else {
        None
    };
    Ok((
        version,
        Sections {
            project_json,
            mapping_json,
            data,
            mixer,
            audio,
            cover,
            regions,
            regions_error,
            sysex,
            orders,
        },
    ))
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], YinError> {
        if self.pos + n > self.buf.len() {
            return Err(YinError::Truncated {
                needed: n,
                available: self.buf.len() - self.pos,
            });
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn read_u16(&mut self) -> Result<u16, YinError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn read_u32(&mut self) -> Result<u32, YinError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_bytes(mixer: Option<Vec<u8>>) -> Vec<u8> {
        pack(Sections {
            project_json: b"{}".to_vec(),
            mapping_json: b"{}".to_vec(),
            data: b"note-data".to_vec(),
            mixer,
            audio: None,
            cover: None,
            regions: None,
            regions_error: None,
            sysex: None,
            orders: None,
        })
    }

    #[test]
    fn truncated_optional_audio_does_not_break_data() {
        let mut bytes = base_bytes(Some(vec![1, 2, 3]));
        // 模拟保存/传输被截断：音频段长度巨大，但后面没有对应 payload。
        bytes.extend_from_slice(&u32::MAX.to_le_bytes());
        let (_version, sections) = unpack(&bytes).expect("工程本体应可读");
        assert_eq!(sections.data, b"note-data");
        assert_eq!(sections.mixer.as_deref(), Some(&[1, 2, 3][..]));
        assert!(sections.audio.is_none());
    }

    #[test]
    fn truncated_optional_mixer_does_not_break_data() {
        let mut bytes = base_bytes(None);
        bytes.extend_from_slice(&u32::MAX.to_le_bytes());
        let (_version, sections) = unpack(&bytes).expect("工程本体应可读");
        assert_eq!(sections.data, b"note-data");
        assert!(sections.mixer.is_none());
        assert!(sections.audio.is_none());
    }

    #[test]
    fn prior_optional_damage_protects_v12_regions_but_not_old_versions() {
        let sections = Sections {
            project_json: b"{}".to_vec(),
            mapping_json: b"{}".to_vec(),
            data: b"data".to_vec(),
            mixer: None,
            audio: None,
            cover: Some(vec![1, 2, 3]),
            regions: Some(vec![9, 9, 9]),
            regions_error: None,
            sysex: None,
            orders: None,
        };
        let mut bytes = pack(sections);
        // 定位 cover 长度字段：header(6) + project len+data + mapping len+data + data len+data + mixer len(0) + audio len(0)。
        let mut off = 6usize;
        for _ in 0..3 {
            let len = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) as usize;
            off += 4 + len;
        }
        off += 4; // zero-length mixer
        off += 4; // zero-length audio
        bytes[off..off + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        let (version, parsed) = unpack(&bytes).expect("工程本体应可读");
        assert_eq!(version, VERSION);
        assert!(parsed.cover.is_none());
        assert!(parsed.regions.is_none());
        assert!(
            parsed.regions_error.is_some(),
            "v12 前序可选段损坏必须保护区域段"
        );

        // 旧版本没有区域段语义：同样损坏不应误报区域受保护。
        bytes[4..6].copy_from_slice(&11u16.to_le_bytes());
        let (_, old) = unpack(&bytes).expect("旧版本工程本体可读");
        assert!(old.regions_error.is_none());
    }
}
