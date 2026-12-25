//! 跨实例剪贴板文件的编解码。
//!
//! 系统剪贴板只存引用文本 `yinhe-clip/1/<id>`，实际数据由复制方后台
//! 流式写入临时文件，粘贴方按引用读取。大内容不经过系统剪贴板的
//! 字符串，复制也不阻塞 UI。
//!
//! 文件布局（全小端）：
//! - header: magic `YHCL` + version u8 + kind u8 + source_ppq u32（v2 起；
//!   v1 没有 PPQ，读取时按未知处理；v3 音符段尾部追加区域对象 JSON 段）
//! - notes: count u64，随后每条 12 字节
//!   `start_tick u32 | end_tick u32 | velocity u8 | key u8 | track u16`
//! - regions（仅 v3）：长度 u64 + UTF-8 JSON `Vec<MirinaeRegion>`
//! - automation: clip_count u32，随后每个 clip:
//!   target（tag u8 + 参数）+ event_count u64，随后每个事件
//!   `tick u32 | value f32 | shape（tag u8 + 可选 4×f32）`
//!
//! target 编码（tag u8）：
//! - 0 = `Param`：device u8（0=ChannelInstrument、1=PluginInstrument、
//!   2=ChannelDsp）+ channel u8 + id u32 + name（len u32 + UTF-8 字节）
//! - 1 = `CC`（controller u8）
//! - 2 = `Rpn`（parameter u16）
//! - 3 = `Nrpn`（parameter u16）
//! - 4 = `Tempo`
//!
//! 旧工程文件不兼容，直接按统一参数模型重新编码。

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use yinhe_types::Note;
use yinhe_types::automation::{AutomationTarget, ParamDevice, SegmentShape};

use crate::clipboard::{
    AutomationClip, AutomationClipboard, ClipboardContent, NotesClipboard, NotesClipboardData,
};

const MAGIC: &[u8; 4] = b"YHCL";
const VERSION: u8 = 2;
const VERSION_LEGACY_NO_PPQ: u8 = 1;
/// v3：音符段尾部追加区域对象 JSON 段（仅在包含区域时写出，保证无区域剪贴板仍是 v2）。
const VERSION_WITH_REGIONS: u8 = 3;
const KIND_NOTES: u8 = 0;
const KIND_AUTOMATION: u8 = 1;
const NOTE_ENTRY_SIZE: u64 = 12;

/// 系统剪贴板引用文本前缀。
pub const CLIP_REF_PREFIX: &str = "yinhe-clip/1/";

/// 生成系统剪贴板引用文本。
pub fn clip_ref(id: &str) -> String {
    format!("{CLIP_REF_PREFIX}{id}")
}

/// 解析系统剪贴板引用文本为 id。非本应用格式返回 None。
pub fn parse_clip_ref(text: &str) -> Option<&str> {
    text.trim()
        .strip_prefix(CLIP_REF_PREFIX)
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
}

/// 剪贴板临时文件目录（系统临时目录下，系统会自行回收）。
pub fn clip_dir() -> PathBuf {
    std::env::temp_dir().join("yinhe-clipboard")
}

/// 某个 id 对应的数据文件路径。
pub fn clip_file_path(id: &str) -> PathBuf {
    clip_dir().join(format!("{id}.yhcl"))
}

/// 清理过期剪贴板临时文件。
///
/// 文件可能正被其他 yinhe 实例读取，只清超过 `max_age` 的旧文件。
pub fn cleanup_stale(max_age: Duration) {
    let Ok(entries) = fs::read_dir(clip_dir()) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("yhcl") {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|m| m.modified()) else {
            continue;
        };
        let stale = now
            .duration_since(modified)
            .map(|age| age > max_age)
            .unwrap_or(false);
        if stale {
            let _ = fs::remove_file(&path);
        }
    }
}

/// 把音符剪贴板写入文件。
///
/// 快照来源走流式遍历，不在内存里物化全量数据。
pub fn write_notes(path: &Path, clipboard: &NotesClipboard) -> io::Result<()> {
    create_parent(path)?;
    let has_regions = clipboard.has_regions();
    let version = if has_regions {
        VERSION_WITH_REGIONS
    } else {
        VERSION
    };
    let mut w = BufWriter::new(File::create(path)?);
    w.write_all(MAGIC)?;
    w.write_all(&[version, KIND_NOTES])?;
    w.write_all(&clipboard.source_ppq.unwrap_or(0).to_le_bytes())?;
    match &clipboard.data {
        NotesClipboardData::Materialized(notes) => {
            w.write_all(&(notes.len() as u64).to_le_bytes())?;
            for (note, key) in notes {
                write_note(&mut w, note, *key)?;
            }
        }
        NotesClipboardData::Snapshot {
            snapshot,
            selection,
        } => {
            let count = count_selected(snapshot, selection.as_ref());
            w.write_all(&count.to_le_bytes())?;
            let mut result = Ok(());
            crate::batch_ops::for_each_selected(snapshot, selection.as_ref(), |note, key| {
                if result.is_ok() {
                    result = write_note(&mut w, note, key);
                }
            });
            result?;
        }
    }
    if has_regions {
        let bytes = serde_json::to_vec(clipboard.regions())
            .map_err(|e| invalid(&format!("region encode failed: {e}")))?;
        w.write_all(&(bytes.len() as u64).to_le_bytes())?;
        w.write_all(&bytes)?;
    }
    w.flush()
}

/// 把自动化剪贴板写入文件（内部先物化选择范围内的锚点）。
pub fn write_automation(path: &Path, clipboard: &AutomationClipboard) -> io::Result<()> {
    let clips = clipboard.collect();
    create_parent(path)?;
    let mut w = BufWriter::new(File::create(path)?);
    w.write_all(MAGIC)?;
    w.write_all(&[VERSION, KIND_AUTOMATION])?;
    w.write_all(&clipboard.source_ppq.unwrap_or(0).to_le_bytes())?;
    w.write_all(&(clips.len() as u32).to_le_bytes())?;
    for clip in &clips {
        write_target(&mut w, &clip.target)?;
        w.write_all(&(clip.events.len() as u64).to_le_bytes())?;
        for (tick, value, shape) in &clip.events {
            w.write_all(&tick.to_le_bytes())?;
            w.write_all(&value.to_le_bytes())?;
            write_shape(&mut w, shape)?;
        }
    }
    w.flush()
}

/// 读取剪贴板文件。
pub fn read(path: &Path) -> io::Result<ClipboardContent> {
    let file_len = fs::metadata(path)?.len();
    let mut r = BufReader::new(File::open(path)?);

    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Err(invalid("bad magic"));
    }
    let mut version = [0u8; 1];
    r.read_exact(&mut version)?;
    let (legacy_no_ppq, version_with_regions) = match version[0] {
        VERSION => (false, false),
        VERSION_WITH_REGIONS => (false, true),
        VERSION_LEGACY_NO_PPQ => (true, false),
        _ => return Err(invalid("unsupported version")),
    };
    let mut kind = [0u8; 1];
    r.read_exact(&mut kind)?;
    if version_with_regions && kind[0] != KIND_NOTES {
        return Err(invalid("regions only supported for notes clipboard"));
    }
    let source_ppq = if legacy_no_ppq {
        None
    } else {
        let ppq = read_u32(&mut r)?;
        (ppq > 0).then_some(ppq)
    };
    match kind[0] {
        KIND_NOTES => {
            let count = read_u64(&mut r)?;
            if count > file_len / NOTE_ENTRY_SIZE + 1 {
                return Err(invalid("note count exceeds file size"));
            }
            let mut notes = Vec::with_capacity(count as usize);
            for _ in 0..count {
                let start_tick = read_u32(&mut r)?;
                let end_tick = read_u32(&mut r)?;
                let mut vb = [0u8; 2];
                r.read_exact(&mut vb)?;
                let track = read_u16(&mut r)?;
                notes.push((
                    Note {
                        id: 0,
                        start_tick,
                        end_tick,
                        velocity: vb[0],
                        track,
                    },
                    vb[1],
                ));
            }
            let regions = if version_with_regions {
                let len = read_u64(&mut r)?;
                if len > file_len {
                    return Err(invalid("region section exceeds file size"));
                }
                let mut bytes = vec![0u8; len as usize];
                r.read_exact(&mut bytes)?;
                serde_json::from_slice::<Vec<yinhe_types::MirinaeRegion>>(&bytes)
                    .map_err(|e| invalid(&format!("region decode failed: {e}")))?
            } else {
                Vec::new()
            };
            Ok(ClipboardContent::Notes(
                NotesClipboard::from_materialized_with_regions(notes, regions, source_ppq),
            ))
        }
        KIND_AUTOMATION => {
            let clip_count = read_u32(&mut r)?;
            if clip_count as u64 > file_len / 2 {
                return Err(invalid("clip count exceeds file size"));
            }
            let mut clips = Vec::with_capacity(clip_count as usize);
            for _ in 0..clip_count {
                let target = read_target(&mut r)?;
                let event_count = read_u64(&mut r)?;
                if event_count > file_len / 9 + 1 {
                    return Err(invalid("event count exceeds file size"));
                }
                let mut events = Vec::with_capacity(event_count as usize);
                for _ in 0..event_count {
                    let tick = read_u32(&mut r)?;
                    let value = read_f32(&mut r)?;
                    let shape = read_shape(&mut r)?;
                    events.push((tick, value, shape));
                }
                clips.push(AutomationClip { target, events });
            }
            Ok(ClipboardContent::Automation(
                AutomationClipboard::from_materialized(clips, source_ppq),
            ))
        }
        _ => Err(invalid("unknown clipboard kind")),
    }
}

// ── 私有辅助 ──

fn create_parent(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

fn count_selected(model: &yinhe_core::YinModel, selection: &yinhe_core::Selection) -> u64 {
    // 与写入路径（`for_each_selected`）同源：成员位图 + 属性筛选一致，
    // 避免文件头计数与实际写出的音符数分裂。
    let mut count = 0u64;
    crate::batch_ops::for_each_selected(model, selection, |_, _| count += 1);
    count
}

fn write_note(w: &mut impl Write, note: &Note, key: u8) -> io::Result<()> {
    w.write_all(&note.start_tick.to_le_bytes())?;
    w.write_all(&note.end_tick.to_le_bytes())?;
    w.write_all(&[note.velocity, key])?;
    w.write_all(&note.track.to_le_bytes())
}

fn write_target(w: &mut impl Write, target: &AutomationTarget) -> io::Result<()> {
    match target {
        AutomationTarget::Param { device, id, name } => {
            match device {
                ParamDevice::ChannelInstrument { channel } => w.write_all(&[0, 0, *channel])?,
                ParamDevice::PluginInstrument { channel, uid } => {
                    w.write_all(&[0, 1, *channel])?;
                    w.write_all(&uid.to_le_bytes())?;
                }
            }
            w.write_all(&id.to_le_bytes())?;
            let bytes = name.as_bytes();
            w.write_all(&(bytes.len() as u32).to_le_bytes())?;
            w.write_all(bytes)
        }
        AutomationTarget::CC { controller } => w.write_all(&[1, *controller]),
        AutomationTarget::PitchBend => w.write_all(&[5]),
        AutomationTarget::Rpn { parameter } => {
            w.write_all(&[2])?;
            w.write_all(&parameter.to_le_bytes())
        }
        AutomationTarget::Nrpn { parameter } => {
            w.write_all(&[3])?;
            w.write_all(&parameter.to_le_bytes())
        }
        AutomationTarget::Tempo => w.write_all(&[4]),
        AutomationTarget::MixerGain { channel } => {
            w.write_all(&[7])?;
            write_channel_id(w, *channel)
        }
        AutomationTarget::MixerPan { channel } => {
            w.write_all(&[8])?;
            write_channel_id(w, *channel)
        }
        AutomationTarget::MixerSend { source, target } => {
            w.write_all(&[9])?;
            write_channel_id(w, *source)?;
            write_channel_id(w, *target)
        }
        AutomationTarget::InsertParam {
            target,
            slot,
            id,
            name,
        } => {
            w.write_all(&[10])?;
            write_channel_id(w, *target)?;
            w.write_all(&(*slot as u32).to_le_bytes())?;
            w.write_all(&id.to_le_bytes())?;
            let bytes = name.as_bytes();
            w.write_all(&(bytes.len() as u32).to_le_bytes())?;
            w.write_all(bytes)
        }
    }
}

/// 写 `ChannelId`（发送目标）：LC / AP / Master 三种。
fn write_channel_id(w: &mut impl Write, id: yinhe_types::ChannelId) -> io::Result<()> {
    match id {
        yinhe_types::ChannelId::Lc(lc) => {
            w.write_all(&[0])?;
            w.write_all(&lc.0.to_le_bytes())
        }
        yinhe_types::ChannelId::Ap(ap) => {
            w.write_all(&[1])?;
            w.write_all(&ap.group.0.to_le_bytes())?;
            w.write_all(&ap.output.to_le_bytes())
        }
        yinhe_types::ChannelId::Master => w.write_all(&[2]),
    }
}

/// 读 `ChannelId`（发送目标）。
fn read_channel_id(r: &mut impl Read) -> io::Result<yinhe_types::ChannelId> {
    use yinhe_types::{ApChannelId, ApGroupId, ChannelId, LogicalChannelId};
    let mut tag = [0u8; 1];
    r.read_exact(&mut tag)?;
    Ok(match tag[0] {
        0 => ChannelId::Lc(LogicalChannelId(read_u16(r)?)),
        1 => ChannelId::Ap(ApChannelId {
            group: ApGroupId(read_u16(r)?),
            output: read_u16(r)?,
        }),
        2 => ChannelId::Master,
        _ => return Err(invalid("unknown channel id")),
    })
}

fn read_string(r: &mut impl Read) -> io::Result<String> {
    let len = read_u32(r)? as u64;
    // take 限流，避免损坏文件用长度字段触发超大预分配。
    let mut s = String::new();
    r.take(len).read_to_string(&mut s)?;
    if s.len() as u64 != len {
        return Err(invalid("truncated string"));
    }
    Ok(s)
}

fn read_target(r: &mut impl Read) -> io::Result<AutomationTarget> {
    let mut tag = [0u8; 1];
    r.read_exact(&mut tag)?;
    Ok(match tag[0] {
        0 => {
            let mut head = [0u8; 2];
            r.read_exact(&mut head)?;
            let channel = head[1];
            let device = match head[0] {
                0 => ParamDevice::ChannelInstrument { channel },
                1 => {
                    let mut ub = [0u8; 8];
                    r.read_exact(&mut ub)?;
                    ParamDevice::PluginInstrument {
                        channel,
                        uid: u64::from_le_bytes(ub),
                    }
                }
                _ => return Err(invalid("unknown param device")),
            };
            AutomationTarget::Param {
                device,
                id: read_u32(r)?,
                name: read_string(r)?,
            }
        }
        1 => {
            let mut v = [0u8; 1];
            r.read_exact(&mut v)?;
            AutomationTarget::CC { controller: v[0] }
        }
        2 => AutomationTarget::Rpn {
            parameter: read_u16(r)?,
        },
        3 => AutomationTarget::Nrpn {
            parameter: read_u16(r)?,
        },
        4 => AutomationTarget::Tempo,
        5 => AutomationTarget::PitchBend,
        7 => AutomationTarget::MixerGain {
            channel: read_channel_id(r)?,
        },
        8 => AutomationTarget::MixerPan {
            channel: read_channel_id(r)?,
        },
        9 => AutomationTarget::MixerSend {
            source: read_channel_id(r)?,
            target: read_channel_id(r)?,
        },
        10 => AutomationTarget::InsertParam {
            target: read_channel_id(r)?,
            slot: read_u32(r)? as usize,
            id: read_u32(r)?,
            name: read_string(r)?,
        },
        _ => return Err(invalid("unknown automation target")),
    })
}

fn write_shape(w: &mut impl Write, shape: &SegmentShape) -> io::Result<()> {
    match shape {
        SegmentShape::Step => w.write_all(&[0]),
        SegmentShape::Curve { x1, y1, x2, y2 } => {
            w.write_all(&[1])?;
            w.write_all(&x1.to_le_bytes())?;
            w.write_all(&y1.to_le_bytes())?;
            w.write_all(&x2.to_le_bytes())?;
            w.write_all(&y2.to_le_bytes())
        }
    }
}

fn read_shape(r: &mut impl Read) -> io::Result<SegmentShape> {
    let mut tag = [0u8; 1];
    r.read_exact(&mut tag)?;
    Ok(match tag[0] {
        0 => SegmentShape::Step,
        1 => SegmentShape::Curve {
            x1: read_f32(r)?,
            y1: read_f32(r)?,
            x2: read_f32(r)?,
            y2: read_f32(r)?,
        },
        _ => return Err(invalid("unknown segment shape")),
    })
}

fn read_u16(r: &mut impl Read) -> io::Result<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_le_bytes(b))
}

fn read_u32(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64(r: &mut impl Read) -> io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

fn read_f32(r: &mut impl Read) -> io::Result<f32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(f32::from_le_bytes(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "yinhe-clip-test-{name}-{}.yhcl",
            std::process::id()
        ))
    }

    #[test]
    fn clip_ref_roundtrip() {
        let r = clip_ref("abc123");
        assert_eq!(parse_clip_ref(&r), Some("abc123"));
        assert_eq!(parse_clip_ref("hello"), None);
        assert_eq!(parse_clip_ref("yinhe-clip/1/"), None);
        assert_eq!(
            parse_clip_ref("  yinhe-clip/1/deadbeef \n"),
            Some("deadbeef")
        );
        assert_eq!(parse_clip_ref("yinhe-clip/1/../etc"), None);
    }

    #[test]
    fn notes_roundtrip_materialized() {
        let path = temp_path("notes-mat");
        let notes = vec![
            (
                Note {
                    id: 0,
                    start_tick: 100,
                    end_tick: 250,
                    velocity: 90,
                    track: 3,
                },
                60u8,
            ),
            (
                Note {
                    id: 0,
                    start_tick: 300,
                    end_tick: 400,
                    velocity: 10,
                    track: 0,
                },
                127u8,
            ),
        ];
        let clipboard = NotesClipboard::from_materialized(notes, Some(480));
        write_notes(&path, &clipboard).unwrap();
        let back = read(&path).unwrap();
        let _ = fs::remove_file(&path);
        match back {
            ClipboardContent::Notes(cb) => {
                assert_eq!(cb.source_ppq, Some(480), "v2 文件应保留源 PPQ");
                let collected = cb.collect();
                assert_eq!(collected.len(), 2);
                assert_eq!(collected[0].0.start_tick, 100);
                assert_eq!(collected[0].0.velocity, 90);
                assert_eq!(collected[0].1, 60);
                assert_eq!(collected[1].0.track, 0);
                assert_eq!(collected[1].1, 127);
            }
            _ => panic!("期望音符剪贴板"),
        }
    }

    #[test]
    fn automation_roundtrip() {
        use yinhe_types::automation::builtin_synth_param;

        let path = temp_path("automation");
        let targets = [
            AutomationTarget::Param {
                device: ParamDevice::ChannelInstrument { channel: 3 },
                id: builtin_synth_param::PITCH_BEND,
                name: String::new(),
            },
            AutomationTarget::Param {
                device: ParamDevice::PluginInstrument {
                    channel: 11,
                    uid: 1,
                },
                id: 0xDEAD_BEEF,
                name: "Filter Cutoff".into(),
            },
            AutomationTarget::CC { controller: 74 },
            AutomationTarget::Rpn { parameter: 0 },
            AutomationTarget::Nrpn { parameter: 1234 },
            AutomationTarget::Tempo,
        ];
        let clipboard = AutomationClipboard::from_materialized(
            targets
                .iter()
                .enumerate()
                .map(|(i, target)| AutomationClip {
                    target: target.clone(),
                    events: match i {
                        0 => vec![
                            (0, 0.5, SegmentShape::Step),
                            (
                                480,
                                0.5,
                                SegmentShape::Curve {
                                    x1: 0.25,
                                    y1: -0.5,
                                    x2: 0.1,
                                    y2: 0.4,
                                },
                            ),
                        ],
                        5 => vec![(0, 120.0, SegmentShape::Step)],
                        _ => vec![],
                    },
                })
                .collect(),
            Some(960),
        );
        write_automation(&path, &clipboard).unwrap();
        let back = read(&path).unwrap();
        let _ = fs::remove_file(&path);
        match back {
            ClipboardContent::Automation(cb) => {
                assert_eq!(cb.source_ppq, Some(960), "v2 文件应保留源 PPQ");
                let clips = cb.collect();
                assert_eq!(clips.len(), targets.len());
                for (clip, expected) in clips.iter().zip(&targets) {
                    assert_eq!(&clip.target, expected);
                }
                assert_eq!(clips[0].events.len(), 2);
                assert_eq!(clips[0].events[1].0, 480);
                assert!((clips[0].events[1].1 - 0.5).abs() < f32::EPSILON);
                assert!(matches!(clips[0].events[1].2, SegmentShape::Curve { .. }));
                assert!((clips[5].events[0].1 - 120.0).abs() < f32::EPSILON);
            }
            _ => panic!("期望自动化剪贴板"),
        }
    }

    #[test]
    fn rejects_unknown_target_tag() {
        let path = temp_path("bad-target");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&[VERSION, KIND_AUTOMATION]);
        bytes.extend_from_slice(&0u32.to_le_bytes()); // source_ppq
        bytes.extend_from_slice(&1u32.to_le_bytes()); // clip_count
        bytes.push(9); // 未知 target tag
        fs::write(&path, &bytes).unwrap();
        assert!(read(&path).is_err());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn rejects_truncated_param_name() {
        let path = temp_path("truncated-name");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&[VERSION, KIND_AUTOMATION]);
        bytes.extend_from_slice(&0u32.to_le_bytes()); // source_ppq
        bytes.extend_from_slice(&1u32.to_le_bytes()); // clip_count
        bytes.extend_from_slice(&[0, 1, 2]); // Param, PluginInstrument, ch 2
        bytes.extend_from_slice(&7u32.to_le_bytes()); // id
        bytes.extend_from_slice(&64u32.to_le_bytes()); // 声明 64 字节 name
        bytes.extend_from_slice(b"short");
        fs::write(&path, &bytes).unwrap();
        assert!(read(&path).is_err());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn rejects_unknown_param_device() {
        let path = temp_path("bad-device");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&[VERSION, KIND_AUTOMATION]);
        bytes.extend_from_slice(&0u32.to_le_bytes()); // source_ppq
        bytes.extend_from_slice(&1u32.to_le_bytes()); // clip_count
        bytes.extend_from_slice(&[0, 9, 0]); // Param，未知 device tag 9
        bytes.extend_from_slice(&1u32.to_le_bytes()); // id
        bytes.extend_from_slice(&0u32.to_le_bytes()); // name len
        fs::write(&path, &bytes).unwrap();
        assert!(read(&path).is_err());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn mixed_notes_and_regions_roundtrip_through_v3_file() {
        use yinhe_types::{MirinaeRegion, Region, RegionId};
        let path = temp_path("mixed-regions");
        let note = Note {
            id: 0,
            start_tick: 100,
            end_tick: 220,
            velocity: 90,
            track: 1,
        };
        let mut region = MirinaeRegion::new(
            RegionId(7),
            1,
            Region::swept_line((50.0, 60.0), (150.0, 62.0), 120.0),
            77,
        );
        region.grid = Some(yinhe_types::RegionGrid::new(
            30,
            yinhe_types::RegionGridAlign::RowStart,
            0.5,
        ));
        region.velocity_gradient = yinhe_types::VelocityGradient::Row {
            start_velocity: 32,
            end_velocity: 127,
        };
        region.mirror_time_axis(400.0);
        let clipboard = NotesClipboard::from_materialized_with_regions(
            vec![(note, 60)],
            vec![region.clone()],
            Some(480),
        );
        write_notes(&path, &clipboard).unwrap();
        let back = read(&path).unwrap();
        let _ = fs::remove_file(&path);
        let ClipboardContent::Notes(cb) = back else {
            panic!("期望混合音符/区域剪贴板");
        };
        assert_eq!(cb.source_ppq, Some(480));
        assert_eq!(cb.collect().len(), 1);
        assert_eq!(cb.regions().len(), 1);
        assert_eq!(cb.regions()[0], region, "区域几何/手柄/联动/力度应完整往返");
    }

    #[test]
    fn rejects_truncated_region_section() {
        let path = temp_path("bad-regions");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&[VERSION_WITH_REGIONS, KIND_NOTES]);
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes()); // 0 notes
        bytes.extend_from_slice(&9999u64.to_le_bytes()); // 声明的区域段长度超出文件
        fs::write(&path, &bytes).unwrap();
        assert!(read(&path).is_err());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn reads_legacy_v1_file_with_unknown_source_ppq() {
        let path = temp_path("legacy-v1");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&[VERSION_LEGACY_NO_PPQ, KIND_NOTES]);
        bytes.extend_from_slice(&1u64.to_le_bytes());
        bytes.extend_from_slice(&100u32.to_le_bytes());
        bytes.extend_from_slice(&200u32.to_le_bytes());
        bytes.extend_from_slice(&[90, 60]);
        bytes.extend_from_slice(&2u16.to_le_bytes());
        fs::write(&path, &bytes).unwrap();
        let back = read(&path).unwrap();
        let _ = fs::remove_file(&path);
        let ClipboardContent::Notes(cb) = back else {
            panic!("期望 v1 音符剪贴板");
        };
        assert_eq!(cb.source_ppq, None, "v1 无 PPQ 字段，应标记为未知");
        let notes = cb.collect();
        assert_eq!(notes.len(), 1);
        assert_eq!((notes[0].0.start_tick, notes[0].0.end_tick), (100, 200));
    }

    #[test]
    fn rejects_bad_magic() {
        let path = temp_path("bad");
        fs::write(&path, b"NOPE").unwrap();
        assert!(read(&path).is_err());
        let _ = fs::remove_file(&path);
    }
}
