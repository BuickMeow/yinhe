//! 最小 SF2 原始采样读取：只解析 RIFF 头、`shdr` 与 `smpl/sm24`。
//!
//! 用途：xsynth 在加载期把采样重采样到目标率，短循环会被尾部截断/整数化。
//! 对短循环，改用源采样率数据 + 播放倍率换算，循环点保持源文件整数帧，
//! 避免目标率循环长度的取整误差（短循环 1 帧可达十几音分）。
//!
//! 不替代 SF2 的 preset/instrument/modulator 解析（仍用 xsynth）；这里只
//! 提供按 `shdr` 索引取原始 mono 采样数据的能力。

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub(super) struct RawSampleHeader {
    pub start: u32,
    pub end: u32,
    pub loop_start: u32,
    pub loop_end: u32,
    pub sample_rate: u32,
    pub origpitch: u8,
    pub sample_type: u16,
}

impl RawSampleHeader {
    pub(super) fn is_mono(&self) -> bool {
        self.sample_type == 1
    }
}

/// 一个 SF2 文件里的原始采样头 + 按需解码缓存。
pub(super) struct RawSf2 {
    file: Mutex<File>,
    smpl: (u64, u64),
    sm24: Option<(u64, u64)>,
    pub samples: Vec<RawSampleHeader>,
    cache: Mutex<HashMap<usize, Arc<[f32]>>>,
}

fn read_at(file: &mut File, offset: u64, len: u64) -> Result<Vec<u8>, String> {
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("SF2 seek: {e}"))?;
    let mut buf = vec![0u8; len as usize];
    file.read_exact(&mut buf)
        .map_err(|e| format!("SF2 read: {e}"))?;
    Ok(buf)
}

fn u32_at(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn scan_chunks(
    file: &mut File,
    start: u64,
    end: u64,
    shdr: &mut Option<(u64, u64)>,
    smpl: &mut Option<(u64, u64)>,
    sm24: &mut Option<(u64, u64)>,
) -> Result<(), String> {
    let mut pos = start;
    while pos + 8 <= end {
        let head = read_at(file, pos, 8)?;
        let id = &head[..4];
        let size = u32_at(&head, 4) as u64;
        let body = pos + 8;
        if body + size > end {
            break;
        }
        if id == b"LIST" && size >= 4 {
            let typ = read_at(file, body, 4)?;
            if &typ == b"pdta" || &typ == b"sdta" {
                scan_chunks(file, body + 4, body + size, shdr, smpl, sm24)?;
            }
        } else if id == b"shdr" {
            *shdr = Some((body, size));
        } else if id == b"smpl" {
            *smpl = Some((body, size));
        } else if id == b"sm24" {
            *sm24 = Some((body, size));
        }
        pos = body + size + (size & 1);
    }
    Ok(())
}

impl RawSf2 {
    pub(super) fn load(path: &std::path::Path) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|e| format!("SF2 open: {e}"))?;
        let len = file
            .metadata()
            .map_err(|e| format!("SF2 metadata: {e}"))?
            .len();
        if len < 12 {
            return Err("SF2 too short".into());
        }
        let riff = read_at(&mut file, 0, 12)?;
        if &riff[..4] != b"RIFF" || &riff[8..12] != b"sfbk" {
            return Err("not a SF2 (RIFF/sfbk)".into());
        }
        let (mut shdr, mut smpl, mut sm24) = (None, None, None);
        scan_chunks(&mut file, 12, len, &mut shdr, &mut smpl, &mut sm24)?;
        let (shdr_off, shdr_len) = shdr.ok_or("SF2 missing shdr")?;
        let smpl = smpl.ok_or("SF2 missing smpl")?;
        let bytes = read_at(&mut file, shdr_off, shdr_len)?;
        let mut samples = Vec::with_capacity(bytes.len() / 46);
        for rec in bytes.as_chunks::<46>().0 {
            let name = &rec[..20];
            if name.starts_with(b"EOS") {
                continue;
            }
            let start = u32_at(rec, 20);
            let end = u32_at(rec, 24);
            let loop_start = u32_at(rec, 28);
            let loop_end = u32_at(rec, 32);
            let sample_rate = u32_at(rec, 36);
            let origpitch = rec[40];
            let sample_type = u16::from_le_bytes([rec[44], rec[45]]);
            if start >= end || sample_rate == 0 {
                continue;
            }
            samples.push(RawSampleHeader {
                start,
                end,
                loop_start,
                loop_end,
                sample_rate,
                origpitch,
                sample_type,
            });
        }
        Ok(Self {
            file: Mutex::new(file),
            smpl,
            sm24,
            samples,
            cache: Mutex::new(HashMap::new()),
        })
    }

    /// 按 `shdr` 顺序取原始 mono 采样（f32，源采样率）。
    ///
    /// 立体声/链接采样返回 None：走 xsynth 的目标率数据，避免重复实现
    /// 左右声道配对。短循环音色绝大多数是 mono。
    pub(super) fn sample_data(&self, idx: usize) -> Option<Arc<[f32]>> {
        let h = self.samples.get(idx)?;
        if !h.is_mono() {
            return None;
        }
        if let Some(cached) = self
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&idx)
        {
            return Some(Arc::clone(cached));
        }
        let frames = (h.end - h.start) as usize;
        let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::with_capacity(frames);
        if let Some((off, _)) = self.sm24 {
            let lo = read_at(
                &mut file,
                self.smpl.0 + u64::from(h.start) * 2,
                frames as u64 * 2,
            )
            .ok()?;
            let hi = read_at(&mut file, off + u64::from(h.start), frames as u64).ok()?;
            for i in 0..frames {
                let b0 = lo[i * 2];
                let b1 = lo[i * 2 + 1];
                let b2 = hi[i];
                let sign = if b2 & 0x80 != 0 { 0xFF } else { 0 };
                let v = i32::from_le_bytes([b0, b1, b2, sign]);
                out.push(v as f32 / 8_388_607.0);
            }
        } else {
            let raw = read_at(
                &mut file,
                self.smpl.0 + u64::from(h.start) * 2,
                frames as u64 * 2,
            )
            .ok()?;
            for i in 0..frames {
                let v = i16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]]);
                out.push(v as f32 / i16::MAX as f32);
            }
        }
        let arc: Arc<[f32]> = Arc::from(out);
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(idx, Arc::clone(&arc));
        Some(arc)
    }
}
