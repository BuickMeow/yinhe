//! 直接读取 Standard MIDI File 字节的自研 SMF 解析器。
//!
//! 不构建中间的 `TrackEvent` / `MidiMessage` 事件对象：`walk_track` 在
//! 借用的文件字节上顺序解码 delta、running status、通道消息与 meta，
//! 通过 sink 回调把事件交给上层。解析器不分配事件数组，也不依赖
//! `midly`。
//!
//! 兼容性与现有非严格读取一致：未知 chunk、重复头、超出文件末尾的
//! chunk 长度按可用字节处理；轨道内损坏事件止于该事件之前，保留已读
//! 出的完整事件。

use std::fmt;

/// SMF 容器或头部解析错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmfError {
    message: &'static str,
}

impl SmfError {
    const fn new(message: &'static str) -> Self {
        Self { message }
    }
}

impl fmt::Display for SmfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)
    }
}

impl std::error::Error for SmfError {}

/// SMF 头部时基。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SmfTiming {
    /// 每拍 tick 数（15 位）。
    Metrical(u16),
    /// SMPTE 时码：帧率与每帧 tick 数（当前导入回退 480 TPB）。
    Timecode { fps: u8, ticks_per_frame: u8 },
}

/// 解析后的 SMF 头部。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SmfHeader {
    pub format: u16,
    pub declared_tracks: u16,
    pub timing: SmfTiming,
}

/// 零拷贝 SMF 容器：头部 + 各 `MTrk` 的字节切片。
pub(crate) struct Smf<'a> {
    pub header: SmfHeader,
    pub tracks: Vec<&'a [u8]>,
}

/// 解析 SMF 容器（支持 RIFF RMID 包装）。
pub(crate) fn parse_smf(data: &[u8]) -> Result<Smf<'_>, SmfError> {
    let raw = if data.starts_with(b"RIFF") {
        unwrap_riff(data)?
    } else {
        data
    };
    if raw.len() < 4 {
        return Err(SmfError::new("not a midi file"));
    }
    if &raw[..4] != b"MThd" {
        return Err(SmfError::new("not a midi file"));
    }
    if raw.len() < 8 {
        return Err(SmfError::new("failed to read chunklen"));
    }
    let header_len = u32::from_be_bytes([raw[4], raw[5], raw[6], raw[7]]) as usize;
    let available = raw.len() - 8;
    let header_len = header_len.min(available);
    let header_data = &raw[8..8 + header_len];
    if header_data.len() < 6 {
        return Err(SmfError::new("invalid midi header"));
    }
    let format = u16::from_be_bytes([header_data[0], header_data[1]]);
    if format > 2 {
        return Err(SmfError::new("invalid smf format"));
    }
    let declared_tracks = u16::from_be_bytes([header_data[2], header_data[3]]);
    let division = u16::from_be_bytes([header_data[4], header_data[5]]);
    let timing = if division & 0x8000 == 0 {
        SmfTiming::Metrical(division & 0x7FFF)
    } else {
        let high = (division >> 8) as u8;
        let fps = (high as i8).wrapping_neg() as u8;
        if !matches!(fps, 24 | 25 | 29 | 30) {
            return Err(SmfError::new("invalid smpte fps"));
        }
        SmfTiming::Timecode {
            fps,
            ticks_per_frame: (division & 0xFF) as u8,
        }
    };

    let mut tracks = Vec::new();
    let mut pos = raw.len().min(8 + header_len);
    while raw.len().saturating_sub(pos) >= 8 {
        let id = &raw[pos..pos + 4];
        let len =
            u32::from_be_bytes([raw[pos + 4], raw[pos + 5], raw[pos + 6], raw[pos + 7]]) as usize;
        pos += 8;
        let remaining = raw.len() - pos;
        let take = len.min(remaining);
        if id == b"MTrk" {
            tracks.push(&raw[pos..pos + take]);
        }
        pos += take;
    }

    Ok(Smf {
        header: SmfHeader {
            format,
            declared_tracks,
            timing,
        },
        tracks,
    })
}

/// 与 midly 的非严格 chunk 读取一致：截断的 chunk 使用剩余字节。
fn unwrap_riff(data: &[u8]) -> Result<&[u8], SmfError> {
    let mut pos = 0usize;
    let read_chunk = |pos: &mut usize| -> Option<([u8; 4], &[u8])> {
        if data.len().saturating_sub(*pos) < 8 {
            return None;
        }
        let mut id = [0u8; 4];
        id.copy_from_slice(&data[*pos..*pos + 4]);
        let len = u32::from_le_bytes([
            data[*pos + 4],
            data[*pos + 5],
            data[*pos + 6],
            data[*pos + 7],
        ]) as usize;
        *pos += 8;
        let take = len.min(data.len() - *pos);
        let payload = &data[*pos..*pos + take];
        *pos += take;
        if len % 2 == 1 && *pos < data.len() {
            *pos += 1;
        }
        Some((id, payload))
    };

    let (id, mut riff) = read_chunk(&mut pos).ok_or(SmfError::new("no main riff chunk"))?;
    if &id != b"RIFF" {
        return Err(SmfError::new("invalid main riff chunk"));
    }
    if riff.len() < 4 || &riff[..4] != b"RMID" {
        return Err(SmfError::new("not an rmid riff file"));
    }
    riff = &riff[4..];
    let mut rpos = 0usize;
    while rpos < riff.len() {
        if riff.len() - rpos < 8 {
            break;
        }
        let id = &riff[rpos..rpos + 4];
        let len = u32::from_le_bytes([
            riff[rpos + 4],
            riff[rpos + 5],
            riff[rpos + 6],
            riff[rpos + 7],
        ]) as usize;
        rpos += 8;
        let take = len.min(riff.len() - rpos);
        let payload = &riff[rpos..rpos + take];
        rpos += take;
        if len % 2 == 1 && rpos < riff.len() {
            rpos += 1;
        }
        if id == b"data" {
            return Ok(payload);
        }
    }
    Err(SmfError::new("no rmid data chunk"))
}

/// 解码后的轨道事件接收器。只回调上层需要的通道消息与 meta。
pub(crate) trait TrackSink {
    /// SysEx 或 F7 续包：`data` 为 varlen 长度之后的原始字节（默认丢弃，由实现方决定保留）。
    #[inline]
    fn sysex(&mut self, _tick: u32, _status: u8, _data: &[u8]) {}

    /// `status` 为完整状态字节（含通道低 4 位）；单字节消息的 `data[1]` 为 0。
    fn channel(&mut self, tick: u32, status: u8, data: [u8; 2]);

    /// `kind` 为 FF meta 类型字节；`payload` 为原始字节（不复制）。
    fn meta(&mut self, tick: u32, kind: u8, payload: &[u8]);
}

/// 顺序遍历一条 MTrk 的全部事件。
///
/// 遇到截断/非法事件时按非严格 SMF 语义在该事件之前停止，不返回错误。
#[inline]
pub(crate) fn walk_track(data: &[u8], sink: &mut impl TrackSink) {
    let mut pos = 0usize;
    let mut tick: u32 = 0;
    let mut running_status: Option<u8> = None;
    let len = data.len();

    while pos < len {
        // delta-time：最多 4 字节、每字节 7 位；EOF 时保留已读值。
        let delta = read_vlq(data, &mut pos);
        tick = tick.wrapping_add(delta);
        if pos >= len {
            return;
        }

        let mut status = data[pos];
        if status < 0x80 {
            match running_status {
                Some(s) => status = s,
                None => return,
            }
        } else {
            pos += 1;
        }

        match status {
            0x80..=0xEF => {
                running_status = Some(status);
                let data_len = match status & 0xF0 {
                    0xC0 | 0xD0 => 1usize,
                    0x80 | 0x90 | 0xA0 | 0xB0 | 0xE0 => 2usize,
                    _ => return,
                };
                if len - pos < data_len {
                    return;
                }
                let d0 = data[pos];
                if d0 & 0x80 != 0 {
                    return;
                }
                let d1 = if data_len == 2 {
                    let b = data[pos + 1];
                    if b & 0x80 != 0 {
                        return;
                    }
                    b
                } else {
                    0
                };
                pos += data_len;
                sink.channel(tick, status, [d0, d1]);
            }
            0xFF => {
                running_status = None;
                if pos >= len {
                    return;
                }
                let kind = data[pos];
                pos += 1;
                let payload = read_varlen_slice(data, &mut pos);
                // 与既有非严格读取一致：FF 59 缺 key/minor 字节时该事件读取失败，
                // 轨道止于该事件之前。
                if kind == 0x59 && payload.len() < 2 {
                    return;
                }
                sink.meta(tick, kind, payload);
            }
            0xF0 | 0xF7 => {
                running_status = None;
                let payload = read_varlen_slice(data, &mut pos);
                sink.sysex(tick, status, payload);
            }
            // SMF 文件不允许 system common / real-time 事件，止于该事件前。
            _ => return,
        }
    }
}

#[inline]
fn read_vlq(data: &[u8], pos: &mut usize) -> u32 {
    let mut value = 0u32;
    for _ in 0..4 {
        if *pos >= data.len() {
            break;
        }
        let byte = data[*pos];
        *pos += 1;
        value = (value << 7) | u32::from(byte & 0x7F);
        if byte & 0x80 == 0 {
            break;
        }
    }
    value
}

#[inline]
fn read_varlen_slice<'a>(data: &'a [u8], pos: &mut usize) -> &'a [u8] {
    let len = read_vlq(data, pos) as usize;
    let start = *pos;
    let remaining = data.len() - start;
    let take = len.min(remaining);
    *pos = start + take;
    &data[start..start + take]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Collect {
        channels: Vec<(u32, u8, [u8; 2])>,
        metas: Vec<(u32, u8, Vec<u8>)>,
    }

    impl TrackSink for Collect {
        fn channel(&mut self, tick: u32, status: u8, data: [u8; 2]) {
            self.channels.push((tick, status, data));
        }

        fn meta(&mut self, tick: u32, kind: u8, payload: &[u8]) {
            self.metas.push((tick, kind, payload.to_vec()));
        }
    }

    #[test]
    fn running_status_and_meta_reset() {
        // delta 0, NoteOn ch0 60 100；delta 1 running status 60 0（NoteOff 语义）；
        // meta 后 running status 清零，继续用旧 running status 的数据字节应被拒绝。
        let track = [
            0x00, 0x90, 60, 100, 0x01, 60, 0, 0x00, 0xFF, 0x01, 0x01, b'x', 0x00, 60, 100,
        ];
        let mut c = Collect::default();
        walk_track(&track, &mut c);
        assert_eq!(c.channels.len(), 2);
        assert_eq!(c.channels[0], (0, 0x90, [60, 100]));
        assert_eq!(c.channels[1], (1, 0x90, [60, 0]));
        assert_eq!(c.metas.len(), 1);
        assert_eq!(c.metas[0].1, 0x01);
    }

    #[test]
    fn truncated_track_keeps_complete_events() {
        let track = [0x00, 0x90, 60, 100, 0x00, 0x90, 61];
        let mut c = Collect::default();
        walk_track(&track, &mut c);
        assert_eq!(c.channels, vec![(0, 0x90, [60, 100])]);
    }

    #[test]
    fn invalid_channel_data_and_system_events_stop_track() {
        // 数据字节最高位置 1：按既有非严格语义止于该事件之前。
        let track = [0x00, 0x90, 60, 100, 0x00, 0x90, 0x80, 64];
        let mut c = Collect::default();
        walk_track(&track, &mut c);
        assert_eq!(c.channels, vec![(0, 0x90, [60, 100])]);

        // SMF 不允许 system common 事件：止于该事件之前。
        let track = [0x00, 0x90, 60, 100, 0x00, 0xF1, 0x00, 0x00, 0x90, 62, 80];
        let mut c = Collect::default();
        walk_track(&track, &mut c);
        assert_eq!(c.channels, vec![(0, 0x90, [60, 100])]);
    }

    #[test]
    fn short_key_signature_meta_stops_track() {
        let track = [0x00, 0xFF, 0x59, 0x01, 0x00, 0x00, 0x90, 60, 100];
        let mut c = Collect::default();
        walk_track(&track, &mut c);
        assert!(c.metas.is_empty());
        assert!(c.channels.is_empty());
    }

    #[test]
    fn rmid_riff_wrapper_is_unwrapped() {
        // 最小 SMF：0 轨，480 PPQ。
        let smf = [b'M', b'T', b'h', b'd', 0, 0, 0, 6, 0, 0, 0, 0, 1, 0xE0];
        let mut rmid = Vec::new();
        rmid.extend_from_slice(b"RIFF");
        let riff_len = (4 + 8 + smf.len()) as u32;
        rmid.extend_from_slice(&riff_len.to_le_bytes());
        rmid.extend_from_slice(b"RMID");
        rmid.extend_from_slice(b"data");
        rmid.extend_from_slice(&(smf.len() as u32).to_le_bytes());
        rmid.extend_from_slice(&smf);
        let parsed = parse_smf(&rmid).expect("应解包 RMID");
        assert_eq!(parsed.header.timing, SmfTiming::Metrical(480));
        assert!(parsed.tracks.is_empty());
    }

    #[test]
    fn invalid_header_is_rejected() {
        assert!(parse_smf(b"").is_err());
        assert!(parse_smf(b"not midi").is_err());
        // format 3 非法。
        let mut bad = Vec::new();
        bad.extend_from_slice(b"MThd");
        bad.extend_from_slice(&6u32.to_be_bytes());
        bad.extend_from_slice(&[0, 3, 0, 0, 1, 0xE0]);
        assert!(parse_smf(&bad).is_err());
    }
}
