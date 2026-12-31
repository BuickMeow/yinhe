//! SF2 2.04 解析：RIFF chunk、preset/instrument zone、generator、modulator、
//! shdr/smpl/sm24 原始采样。
//!
//! 解析策略：
//! - 头部（phdr/pbag/pgen/pmod/inst/ibag/igen/imod/shdr）一次读入；
//! - 每个 preset 在加载期展开为 [`RawRegion`]：instrument zone 覆盖 global，
//!   preset zone 叠加（SF2.04 9.4），modulator 按“instrument 覆盖默认、
//!   preset 叠加”合并；
//! - 采样数据按需解码并缓存，**保留源采样率**；播放倍率在 key map 里乘
//!   `源采样率 / 目标采样率`，循环点保持源文件整数帧（短循环零取整误差）。
//!
//! 不支持：ROM sample、SF3 Vorbis、modulator 链接目标（dest bit 15）。
//! 这些都直接忽略并回退到“无该区域”，不会影响其它区域。

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use super::sf2_runtime::*;

const SHDR_SIZE: usize = 46;
const PHDR_SIZE: usize = 38;
const INST_SIZE: usize = 22;
const BAG_SIZE: usize = 4;
const GEN_SIZE: usize = 4;
const MOD_SIZE: usize = 10;

#[derive(Clone, Debug)]
pub(super) struct RawSampleHeader {
    pub start: u32,
    pub end: u32,
    pub loop_start: u32,
    pub loop_end: u32,
    pub sample_rate: u32,
    pub origpitch: u8,
    pub pitchadj: i8,
    pub sample_link: u16,
    pub sample_type: u16,
}

impl RawSampleHeader {
    pub(super) fn is_left(&self) -> bool {
        self.sample_type & 0x0004 != 0
    }
    pub(super) fn is_right(&self) -> bool {
        self.sample_type & 0x0002 != 0
    }
}

#[derive(Clone, Debug)]
pub(super) struct RawRegion {
    pub gens: [f32; NUM_GENERATORS],
    pub has_filter: bool,
    pub mods: Vec<Modulator>,
    pub sample: u16,
    pub key_low: u8,
    pub key_high: u8,
    pub vel_low: u8,
    pub vel_high: u8,
}

#[derive(Clone, Debug)]
pub(super) struct RawPreset {
    pub bank: u16,
    pub preset: u16,
    /// 原始 preset zone（惰性展开：只有真正用到的 preset 才合并 instrument）。
    pub zones: Vec<RawZone>,
}

#[derive(Clone, Debug)]
pub(super) struct RawZone {
    gens: [f32; NUM_GENERATORS],
    set: [bool; NUM_GENERATORS],
    mods: Vec<Modulator>,
    key: (u8, u8),
    vel: (u8, u8),
    has_key: bool,
    has_vel: bool,
    pub(super) index: Option<u16>,
}

impl RawZone {
    fn new() -> Self {
        Self {
            gens: default_generators(),
            set: [false; NUM_GENERATORS],
            mods: Vec::new(),
            key: (0, 127),
            vel: (0, 127),
            has_key: false,
            has_vel: false,
            index: None,
        }
    }
}

/// 一个 SF2 文件的全部头部 + 采样访问器。
pub(super) struct RawSf2 {
    path: PathBuf,
    smpl: (u64, u64),
    sm24: Option<(u64, u64)>,
    pub samples: Vec<RawSampleHeader>,
    pub presets: Vec<RawPreset>,
    pub instruments: Vec<Vec<RawZone>>,
    cache: SampleCache,
}

type SampleCache = Mutex<HashMap<(usize, usize), (Arc<[f32]>, f32)>>;

fn read_at(file: &mut File, offset: u64, len: u64) -> Result<Vec<u8>, String> {
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("SF2 seek: {e}"))?;
    let mut buf = vec![0u8; len as usize];
    file.read_exact(&mut buf)
        .map_err(|e| format!("SF2 read: {e}"))?;
    Ok(buf)
}

fn u16_at(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}
fn i16_at(b: &[u8], off: usize) -> i16 {
    i16::from_le_bytes([b[off], b[off + 1]])
}
fn u32_at(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[derive(Default)]
struct Chunks {
    phdr: Option<(u64, u64)>,
    pbag: Option<(u64, u64)>,
    pgen: Option<(u64, u64)>,
    pmod: Option<(u64, u64)>,
    inst: Option<(u64, u64)>,
    ibag: Option<(u64, u64)>,
    igen: Option<(u64, u64)>,
    imod: Option<(u64, u64)>,
    shdr: Option<(u64, u64)>,
    smpl: Option<(u64, u64)>,
    sm24: Option<(u64, u64)>,
}

fn scan_chunks(file: &mut File, start: u64, end: u64, out: &mut Chunks) -> Result<(), String> {
    let mut pos = start;
    while pos + 8 <= end {
        let head = read_at(file, pos, 8)?;
        let id = &head[..4];
        let size = u32_at(&head, 4) as u64;
        let body = pos + 8;
        if size > end.saturating_sub(body) {
            break;
        }
        if id == b"LIST" && size >= 4 {
            let typ = read_at(file, body, 4)?;
            if &typ == b"pdta" || &typ == b"sdta" {
                scan_chunks(file, body + 4, body + size, out)?;
            }
        } else {
            match id {
                b"phdr" => out.phdr = Some((body, size)),
                b"pbag" => out.pbag = Some((body, size)),
                b"pgen" => out.pgen = Some((body, size)),
                b"pmod" => out.pmod = Some((body, size)),
                b"inst" => out.inst = Some((body, size)),
                b"ibag" => out.ibag = Some((body, size)),
                b"igen" => out.igen = Some((body, size)),
                b"imod" => out.imod = Some((body, size)),
                b"shdr" => out.shdr = Some((body, size)),
                b"smpl" => out.smpl = Some((body, size)),
                b"sm24" => out.sm24 = Some((body, size)),
                _ => {}
            }
        }
        pos = body + size + (size & 1);
    }
    Ok(())
}

fn parse_sources(oper: u16) -> Option<ModSource> {
    let index = (oper & 0x7f) as u8;
    let is_cc = oper & 0x0080 != 0;
    let negative = oper & 0x0100 != 0;
    let bipolar = oper & 0x0200 != 0;
    let curve = match (oper >> 10) & 0x3f {
        0 => Curve::Linear,
        1 => Curve::Concave,
        2 => Curve::Convex,
        3 => Curve::Switch,
        _ => return None,
    };
    let kind = if is_cc {
        SourceKind::None
    } else {
        match index {
            0 => SourceKind::None,
            2 => SourceKind::Velocity,
            3 => SourceKind::Key,
            10 => SourceKind::KeyPressure,
            13 => SourceKind::ChannelPressure,
            14 => SourceKind::PitchWheel,
            16 => SourceKind::PitchWheelSens,
            // Link / 未知来源：忽略该调制器。
            _ => return None,
        }
    };
    Some(ModSource {
        kind,
        is_cc,
        index,
        negative,
        bipolar,
        curve,
    })
}

fn parse_modulators(bytes: &[u8], out: &mut Vec<Modulator>) {
    for rec in bytes.as_chunks::<MOD_SIZE>().0 {
        let dest = u16::from_le_bytes([rec[2], rec[3]]);
        if dest & 0x8000 != 0 || dest as usize >= NUM_GENERATORS {
            continue;
        }
        let amount = i16_at(rec, 4);
        // IMOD/PMOD 的终止记录全零；显式 amount=0 的 modulator 是合法的
        // （用于抑制默认 modulator），不能丢。
        if u16_at(rec, 0) == 0
            && dest == 0
            && amount == 0
            && u16_at(rec, 6) == 0
            && u16_at(rec, 8) == 0
        {
            continue;
        }
        let Some(src1) = parse_sources(u16_at(rec, 0)) else {
            continue;
        };
        let Some(src2) = parse_sources(u16_at(rec, 6)) else {
            continue;
        };
        let transform = u16_at(rec, 8);
        if transform > 1 {
            continue;
        }
        out.push(Modulator {
            src1,
            src2,
            dest: dest as u8,
            amount: f32::from(amount),
            absolute: transform == 1,
        });
    }
}

fn parse_zones(
    bags: &[u8],
    gens: &[u8],
    mods: &[u8],
    instrument_level: bool,
    zone_count: usize,
    last_gen_end: usize,
    last_mod_end: usize,
) -> Vec<RawZone> {
    let gen_records = gens.len() / GEN_SIZE;
    let mut out = Vec::with_capacity(zone_count);
    for i in 0..zone_count {
        let gen_start = u16_at(bags, i * BAG_SIZE) as usize;
        let gen_end = if i + 1 < zone_count {
            u16_at(bags, (i + 1) * BAG_SIZE) as usize
        } else {
            last_gen_end
        }
        .min(gen_records);
        if gen_start >= gen_end {
            continue;
        }
        let mut zone = RawZone::new();
        for g in gen_start..gen_end {
            let off = g * GEN_SIZE;
            let id = u16_at(gens, off);
            let raw = u16_at(gens, off + 2);
            let amount = raw as i16;
            if id as usize >= NUM_GENERATORS {
                continue;
            }
            let id = id as usize;
            match id {
                GEN_KEY_RANGE => {
                    zone.key = ((raw & 0x7f) as u8, ((raw >> 8) & 0x7f) as u8);
                    zone.has_key = true;
                }
                GEN_VEL_RANGE => {
                    zone.vel = ((raw & 0x7f) as u8, ((raw >> 8) & 0x7f) as u8);
                    zone.has_vel = true;
                }

                GEN_INSTRUMENT if !instrument_level => zone.index = Some(raw),
                GEN_SAMPLE_ID if instrument_level => zone.index = Some(raw),
                // 不做 FluidSynth 的 EMU 0.4 attenuation 缩放：本工程的
                // 输出增益/混音台是按 xsynth/BASSMIDI 的量级标定的，再乘 0.4
                // 会让多数音色响 8~12 dB（黑乐谱直接削顶）。保留原始 cB。
                GEN_ATTENUATION => {
                    zone.gens[id] = f32::from(amount);
                    zone.set[id] = true;
                }
                GEN_KEYNUM | GEN_VELOCITY | GEN_OVERRIDING_ROOT_KEY => {
                    zone.gens[id] = f32::from(amount);
                    zone.set[id] = true;
                }
                _ => {
                    zone.gens[id] = f32::from(amount);
                    zone.set[id] = true;
                }
            }
        }
        // 每个 zone 只读自己的 modulator 区间（模组索引同样由 bag 指定）。
        let mod_count = mods.len() / MOD_SIZE;
        let mod_start = (u16_at(bags, i * BAG_SIZE + 2) as usize).min(mod_count);
        let mod_end = if i + 1 < zone_count {
            u16_at(bags, (i + 1) * BAG_SIZE + 2) as usize
        } else {
            last_mod_end
        }
        .min(mod_count);
        if mod_start < mod_end {
            parse_modulators(
                &mods[mod_start * MOD_SIZE..mod_end * MOD_SIZE],
                &mut zone.mods,
            );
        }
        out.push(zone);
    }
    out
}

/// 局部 zone 覆盖全局 zone；modulator 按“局部替换相同全局”合并。
fn merge_zone(local: &RawZone, global: Option<&RawZone>) -> RawZone {
    let mut out = RawZone::new();
    for i in 0..NUM_GENERATORS {
        if local.set[i] {
            out.gens[i] = local.gens[i];
            out.set[i] = true;
        } else if let Some(g) = global
            && g.set[i]
        {
            out.gens[i] = g.gens[i];
            out.set[i] = true;
        }
    }
    out.key = if local.has_key {
        local.key
    } else {
        global.map(|g| g.key).unwrap_or((0, 127))
    };
    out.vel = if local.has_vel {
        local.vel
    } else {
        global.map(|g| g.vel).unwrap_or((0, 127))
    };
    out.has_key = local.has_key || global.is_some_and(|g| g.has_key);
    out.has_vel = local.has_vel || global.is_some_and(|g| g.has_vel);
    out.index = local.index;

    out.mods.extend(local.mods.iter().copied());
    if let Some(g) = global {
        for m in &g.mods {
            if !out.mods.iter().any(|l| l.same_identity(m)) {
                out.mods.push(*m);
            }
        }
    }
    out
}

/// 默认 modulator：只包含混音台不负责、且实际影响听感的部分。
///
/// 不包含 CC7/CC10/CC11（通道条已处理，重复应用会双重衰减/声像）、
/// 弯音轮（ChannelState 已按 RPN0 施加）、velocity→filter（BASSMIDI
/// 实测不应用默认的 24 dB 速度滤波；显式 modulator 仍生效）。
fn default_modulators() -> Vec<Modulator> {
    let velocity = ModSource {
        kind: SourceKind::Velocity,
        is_cc: false,
        index: 2,
        negative: true,
        bipolar: false,
        curve: Curve::Concave,
    };
    let cc = |n: u8| ModSource {
        kind: SourceKind::None,
        is_cc: true,
        index: n,
        negative: false,
        bipolar: false,
        curve: Curve::Linear,
    };
    let chan_pressure = ModSource {
        kind: SourceKind::ChannelPressure,
        is_cc: false,
        index: 13,
        negative: false,
        bipolar: false,
        curve: Curve::Linear,
    };
    let none = ModSource {
        kind: SourceKind::None,
        is_cc: false,
        index: 0,
        negative: false,
        bipolar: false,
        curve: Curve::Linear,
    };
    vec![
        // SF2.04 8.4.1 velocity → initialAttenuation
        Modulator {
            src1: velocity,
            src2: none,
            dest: GEN_ATTENUATION as u8,
            amount: 960.0,
            absolute: false,
        },
        // 8.4.3 channel pressure → VibLFO→pitch
        Modulator {
            src1: chan_pressure,
            src2: none,
            dest: GEN_VIBLFO_TO_PITCH as u8,
            amount: 50.0,
            absolute: false,
        },
        // 8.4.4 CC1 → VibLFO→pitch
        Modulator {
            src1: cc(1),
            src2: none,
            dest: GEN_VIBLFO_TO_PITCH as u8,
            amount: 50.0,
            absolute: false,
        },
        // 8.4.8 CC91 → reverb send
        Modulator {
            src1: cc(91),
            src2: none,
            dest: GEN_REVERB_SEND as u8,
            amount: 200.0,
            absolute: false,
        },
        // 8.4.9 CC93 → chorus send
        Modulator {
            src1: cc(93),
            src2: none,
            dest: GEN_CHORUS_SEND as u8,
            amount: 200.0,
            absolute: false,
        },
    ]
}

fn apply_instrument_mods(list: &mut Vec<Modulator>, zone_mods: &[Modulator]) {
    for m in zone_mods {
        if let Some(existing) = list.iter_mut().find(|e| e.same_identity(m)) {
            *existing = *m;
        } else {
            list.push(*m);
        }
    }
}

fn apply_preset_mods(list: &mut Vec<Modulator>, zone_mods: &[Modulator]) {
    for m in zone_mods {
        if m.amount == 0.0 {
            continue;
        }
        if let Some(existing) = list.iter_mut().find(|e| e.same_identity(m)) {
            existing.amount += m.amount;
        } else {
            list.push(*m);
        }
    }
}

fn preset_generator_valid(id: usize) -> bool {
    !matches!(
        id,
        GEN_START_ADDROFS
            | GEN_END_ADDROFS
            | GEN_STARTLOOP_ADDROFS
            | GEN_ENDLOOP_ADDROFS
            | GEN_START_ADDR_COARSE
            | GEN_END_ADDR_COARSE
            | GEN_STARTLOOP_ADDR_COARSE
            | GEN_ENDLOOP_ADDR_COARSE
            | GEN_KEYNUM
            | GEN_VELOCITY
            | GEN_INSTRUMENT
            | GEN_SAMPLE_ID
            | GEN_SAMPLE_MODES
            | GEN_EXCLUSIVE_CLASS
            | GEN_OVERRIDING_ROOT_KEY
            | GEN_KEY_RANGE
            | GEN_VEL_RANGE
    )
}

pub(super) fn build_preset_regions(
    preset_zones: &[RawZone],
    instruments: &[Vec<RawZone>],
    samples: &[RawSampleHeader],
) -> Vec<RawRegion> {
    let mut out = Vec::new();
    let global = preset_zones.first().filter(|z| z.index.is_none()).cloned();
    for pz in preset_zones {
        if pz.index.is_none() {
            continue;
        }
        let merged_preset = merge_zone(pz, global.as_ref());
        let Some(inst_idx) = merged_preset.index else {
            continue;
        };
        let Some(inst_zones) = instruments.get(inst_idx as usize) else {
            continue;
        };
        let inst_global = inst_zones.first().filter(|z| z.index.is_none()).cloned();
        for iz in inst_zones {
            if iz.index.is_none() {
                continue;
            }
            let merged_inst = merge_zone(iz, inst_global.as_ref());
            let Some(sample_idx) = merged_inst.index else {
                continue;
            };
            if samples.get(sample_idx as usize).is_none() {
                continue;
            }
            let key_low = merged_preset.key.0.max(merged_inst.key.0);
            let key_high = merged_preset.key.1.min(merged_inst.key.1);
            let vel_low = merged_preset.vel.0.max(merged_inst.vel.0);
            let vel_high = merged_preset.vel.1.min(merged_inst.vel.1);
            if key_low > key_high || vel_low > vel_high {
                continue;
            }

            let mut gens = merged_inst.gens;
            for i in 0..NUM_GENERATORS {
                if merged_preset.set[i] && preset_generator_valid(i) {
                    gens[i] += merged_preset.gens[i];
                }
            }
            let has_filter = merged_inst.set[GEN_FILTER_FC]
                || merged_preset.set[GEN_FILTER_FC]
                || merged_inst
                    .mods
                    .iter()
                    .chain(merged_preset.mods.iter())
                    .any(|m| m.dest as usize == GEN_FILTER_FC);
            let mut mods = default_modulators();
            apply_instrument_mods(&mut mods, &merged_inst.mods);
            apply_preset_mods(&mut mods, &merged_preset.mods);

            out.push(RawRegion {
                gens,
                has_filter,
                mods,
                sample: sample_idx,
                key_low,
                key_high,
                vel_low,
                vel_high,
            });
        }
    }
    out
}

/// 合并 24-bit SoundFont 采样：`smpl` 是高 16 位（有符号），`sm24` 是低 8 位
/// （无符号）。SF2.04 `sm24` 块是 16-bit `smpl` 的低字节扩展，不能把 `sm24`
/// 当成最高字节/符号位（否则会得到白噪声）。
#[inline]
fn sm24_sample(lo16: [u8; 2], hi8: u8) -> f32 {
    let v = (i32::from(i16::from_le_bytes(lo16)) << 8) | i32::from(hi8);
    v as f32 / 8_388_607.0
}

/// 只读 `phdr` 枚举 SF2 预设，不解析区域/采样。
pub(super) fn list_sf2_presets(
    path: &std::path::Path,
) -> Result<Vec<super::Sf2PresetInfo>, String> {
    let mut file = File::open(path).map_err(|e| format!("无法打开 SF2 文件: {e}"))?;
    let len = file
        .metadata()
        .map_err(|e| format!("读取 SF2 元数据失败: {e}"))?
        .len();
    if len < 12 {
        return Err("SF2 文件过短".to_string());
    }
    let head = read_at(&mut file, 0, 12)?;
    if &head[..4] != b"RIFF" || &head[8..12] != b"sfbk" {
        return Err("不是有效的 SF2 (RIFF sfbk) 文件".to_string());
    }
    let mut chunks = Chunks::default();
    scan_chunks(&mut file, 12, len, &mut chunks)?;
    let (phdr_off, phdr_len) = chunks.phdr.ok_or_else(|| "SF2 缺少 phdr 块".to_string())?;
    let phdr = read_at(&mut file, phdr_off, phdr_len)?;
    let mut out = Vec::new();
    for rec in phdr.as_chunks::<PHDR_SIZE>().0 {
        if rec.starts_with(b"EOP") {
            continue;
        }
        let preset = u16_at(rec, 20);
        let bank = u16_at(rec, 22);
        if preset > 127 {
            continue;
        }
        let raw_name = &rec[..20];
        let end = raw_name.iter().position(|&b| b == 0).unwrap_or(20);
        let name = String::from_utf8_lossy(&raw_name[..end]).trim().to_string();
        out.push(super::Sf2PresetInfo {
            bank,
            preset: preset as u8,
            name,
        });
    }
    Ok(out)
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
        let mut chunks = Chunks::default();
        scan_chunks(&mut file, 12, len, &mut chunks)?;

        let shdr = chunks.shdr.ok_or("SF2 missing shdr")?;
        let smpl = chunks.smpl.ok_or("SF2 missing smpl")?;
        let shdr_bytes = read_at(&mut file, shdr.0, shdr.1)?;
        let mut samples = Vec::with_capacity(shdr_bytes.len() / SHDR_SIZE);
        for rec in shdr_bytes.as_chunks::<SHDR_SIZE>().0 {
            if rec.starts_with(b"EOS") {
                continue;
            }
            let start = u32_at(rec, 20);
            let end = u32_at(rec, 24);
            let sample_rate = u32_at(rec, 36);
            if start >= end || sample_rate == 0 {
                continue;
            }
            samples.push(RawSampleHeader {
                start,
                end,
                loop_start: u32_at(rec, 28),
                loop_end: u32_at(rec, 32),
                sample_rate,
                origpitch: rec[40],
                pitchadj: rec[41] as i8,
                sample_link: u16_at(rec, 42),
                sample_type: u16_at(rec, 44),
            });
        }

        let ibag = read_chunk_exact(&mut file, chunks.ibag, "ibag")?;
        let igen = read_chunk_exact(&mut file, chunks.igen, "igen")?;
        let imod = read_chunk_optional(&mut file, chunks.imod)?;
        let pbag = read_chunk_exact(&mut file, chunks.pbag, "pbag")?;
        let pgen = read_chunk_exact(&mut file, chunks.pgen, "pgen")?;
        let pmod = read_chunk_optional(&mut file, chunks.pmod)?;
        let phdr = read_chunk_exact(&mut file, chunks.phdr, "phdr")?;
        let inst = read_chunk_exact(&mut file, chunks.inst, "inst")?;

        // ibag 与 inst 的 bag 索引：instrument i 的 zone 区间是
        // ibag[inst[i].bag] .. ibag[inst[i+1].bag]。
        let inst_records: Vec<&[u8]> = inst
            .as_chunks::<INST_SIZE>()
            .0
            .iter()
            .filter(|rec| !rec.starts_with(b"EOI"))
            .map(|rec| rec.as_slice())
            .collect();
        let mut instruments = Vec::with_capacity(inst_records.len());
        let mut bag_starts: Vec<usize> = inst_records
            .iter()
            .map(|rec| u16_at(rec, 20) as usize)
            .collect();
        bag_starts.push(ibag.len() / BAG_SIZE);
        for i in 0..bag_starts.len().saturating_sub(1) {
            let bag_total = ibag.len() / BAG_SIZE;
            let lo = bag_starts[i].min(bag_total);
            let hi = bag_starts[i + 1].min(bag_total);
            let zone_count = hi.saturating_sub(lo);
            let last_gen_end = if hi < bag_total {
                u16_at(&ibag, hi * BAG_SIZE) as usize
            } else {
                igen.len() / GEN_SIZE
            };
            let last_mod_end = if hi < bag_total {
                u16_at(&ibag, hi * BAG_SIZE + 2) as usize
            } else {
                imod.len() / MOD_SIZE
            };
            let bag_slice = &ibag[lo * BAG_SIZE..hi * BAG_SIZE];
            instruments.push(parse_zones(
                bag_slice,
                &igen,
                &imod,
                true,
                zone_count,
                last_gen_end,
                last_mod_end,
            ));
        }

        let phdr_records = phdr.as_chunks::<PHDR_SIZE>().0;
        let mut preset_headers = Vec::new();
        for rec in phdr_records {
            if rec.starts_with(b"EOP") {
                continue;
            }
            preset_headers.push((
                u16_at(rec, 22),          // bank
                u16_at(rec, 20),          // preset
                u16_at(rec, 24) as usize, // presetBagNdx
            ));
        }
        let mut preset_bag_starts: Vec<usize> =
            preset_headers.iter().map(|(_, _, bag)| *bag).collect();
        preset_bag_starts.push(pbag.len() / BAG_SIZE);
        let mut presets = Vec::with_capacity(preset_headers.len());
        for (i, (bank, preset, _)) in preset_headers.iter().enumerate() {
            let bag_total = pbag.len() / BAG_SIZE;
            let lo = preset_bag_starts[i].min(bag_total);
            let hi = preset_bag_starts[i + 1].min(bag_total);
            let zone_count = hi.saturating_sub(lo);
            let last_gen_end = if hi < bag_total {
                u16_at(&pbag, hi * BAG_SIZE) as usize
            } else {
                pgen.len() / GEN_SIZE
            };
            let last_mod_end = if hi < bag_total {
                u16_at(&pbag, hi * BAG_SIZE + 2) as usize
            } else {
                pmod.len() / MOD_SIZE
            };
            let bag_slice = &pbag[lo * BAG_SIZE..hi * BAG_SIZE];
            let zones = parse_zones(
                bag_slice,
                &pgen,
                &pmod,
                false,
                zone_count,
                last_gen_end,
                last_mod_end,
            );
            presets.push(RawPreset {
                bank: *bank,
                preset: *preset,
                zones,
            });
        }

        Ok(Self {
            path: path.to_path_buf(),
            smpl,
            sm24: chunks.sm24,
            samples,
            presets,
            instruments,
            cache: Mutex::new(HashMap::new()),
        })
    }

    /// 解码一个 sample（源采样率）。立体声返回交错 LRLR。
    ///
    /// 左右声道通过 `sample_link` 配对；找不到配对时按 mono 处理。
    pub(super) fn sample_data(&self, idx: usize) -> Option<(Arc<[f32]>, f32)> {
        let h = self.samples.get(idx)?;
        // ROM sample（0x8000）与 SF3 Vorbis（0x0010）不在 SF2 的 smpl 16-bit
        // 格式里，直接跳过该 region，避免把压缩数据当 PCM 播放成噪声。
        if h.sample_type & 0x8010 != 0 {
            return None;
        }
        let (left_idx, right_idx) = if h.is_left() {
            let r = h.sample_link as usize;
            if r < self.samples.len() && r != idx {
                (idx, r)
            } else {
                (idx, idx)
            }
        } else if h.is_right() {
            let l = h.sample_link as usize;
            if l < self.samples.len() && l != idx {
                (l, idx)
            } else {
                (idx, idx)
            }
        } else {
            (idx, idx)
        };
        let key = (left_idx, right_idx);
        if let Some((data, peak)) = self
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
        {
            return Some((Arc::clone(data), *peak));
        }
        let data = {
            #[cfg(feature = "tracy")]
            let _read_samples_span = tracy_client::span!("SF::ReadSamples");
            if left_idx == right_idx {
                self.decode(idx)?
            } else {
                let left = self.decode(left_idx)?;
                let right = self.decode(right_idx)?;
                let frames = left.len().min(right.len());
                let mut out = Vec::with_capacity(frames * 2);
                for i in 0..frames {
                    out.push(left[i]);
                    out.push(right[i]);
                }
                Arc::from(out)
            }
        };
        let peak = data.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, (Arc::clone(&data), peak));
        Some((data, peak))
    }

    fn decode(&self, idx: usize) -> Option<Arc<[f32]>> {
        let h = self.samples.get(idx)?;
        let frames = (h.end - h.start) as usize;
        let mut file = File::open(&self.path).ok()?;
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
                let lo16 = [lo[i * 2], lo[i * 2 + 1]];
                out.push(sm24_sample(lo16, hi[i]));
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
        Some(Arc::from(out))
    }
}

fn read_chunk_exact(
    file: &mut File,
    chunk: Option<(u64, u64)>,
    name: &str,
) -> Result<Vec<u8>, String> {
    let (off, len) = chunk.ok_or_else(|| format!("SF2 missing {name}"))?;
    read_at(file, off, len)
}

/// pmod/imod 在规范里必须存在，但部分精简/导出库省略；按空列表处理。
fn read_chunk_optional(file: &mut File, chunk: Option<(u64, u64)>) -> Result<Vec<u8>, String> {
    match chunk {
        Some((off, len)) => read_at(file, off, len),
        None => Ok(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sm24_uses_smpl_as_high_16_bits_and_sm24_as_low_8_bits() {
        // 0x123456：高低字节不能被颠倒成 0x561234。
        let positive = sm24_sample([0x34, 0x12], 0x56);
        assert!((positive - 0x12_3456 as f32 / 8_388_607.0).abs() < 1e-9);
        // -256 = 0xFFFF00：smpl 0xFFFF（高 16 位），sm24 0x00（低 8 位）。
        let negative = sm24_sample([0xFF, 0xFF], 0x00);
        assert!((negative - (-256.0 / 8_388_607.0)).abs() < 1e-12);
        // 满量程端点：0x7FFFFF → 1，0x800000 → 略小于 -1。
        assert!((sm24_sample([0xFF, 0x7F], 0xFF) - 1.0).abs() < 1e-9);
        assert!((sm24_sample([0x00, 0x80], 0x00) - (-8_388_608.0 / 8_388_607.0)).abs() < 1e-6);
    }

    #[test]
    fn parses_source_flags() {
        // 0x0502 = curve concave(1)<<10 | negative | index 2 (velocity)
        let s = parse_sources(0x0502).unwrap();
        assert_eq!(s.kind, SourceKind::Velocity);
        assert!(s.negative);
        assert!(!s.bipolar);
        assert_eq!(s.curve, Curve::Concave);
        // CC1 linear positive unipolar
        let s = parse_sources(0x0081).unwrap();
        assert!(s.is_cc);
        assert_eq!(s.index, 1);
    }

    #[test]
    fn parses_modulator_record() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&0x0502u16.to_le_bytes());
        buf.extend_from_slice(&48u16.to_le_bytes());
        buf.extend_from_slice(&960i16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        let mut out = Vec::new();
        parse_modulators(&buf, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].dest, GEN_ATTENUATION as u8);
        assert_eq!(out[0].amount, 960.0);
    }

    #[test]
    fn zone_reads_only_its_own_modulator_range() {
        // 两个 bag（zone0 + terminal），zone0 的 mod 区间是 0..1，
        // 后面还有一个属于别的 zone 的 modulator，不能被读进来。
        let mut bags = Vec::new();
        bags.extend_from_slice(&0u16.to_le_bytes()); // zone0 gen 0
        bags.extend_from_slice(&0u16.to_le_bytes()); // zone0 mod 0
        bags.extend_from_slice(&1u16.to_le_bytes()); // terminal gen 1
        bags.extend_from_slice(&1u16.to_le_bytes()); // terminal mod 1
        let mut gens = Vec::new();
        gens.extend_from_slice(&53u16.to_le_bytes()); // sampleID
        gens.extend_from_slice(&0u16.to_le_bytes());
        let mut mods = Vec::new();
        // zone0: CC1 -> VibLFOToPitch, amount 50
        mods.extend_from_slice(&0x0081u16.to_le_bytes());
        mods.extend_from_slice(&6u16.to_le_bytes());
        mods.extend_from_slice(&50i16.to_le_bytes());
        mods.extend_from_slice(&0u16.to_le_bytes());
        mods.extend_from_slice(&0u16.to_le_bytes());
        // 别的 zone 的 modulator：不能出现在 zone0
        mods.extend_from_slice(&0x0081u16.to_le_bytes());
        mods.extend_from_slice(&8u16.to_le_bytes());
        mods.extend_from_slice(&(-2400i16).to_le_bytes());
        mods.extend_from_slice(&0u16.to_le_bytes());
        mods.extend_from_slice(&0u16.to_le_bytes());

        let zones = parse_zones(&bags, &gens, &mods, true, 1, 1, 1);
        assert_eq!(zones.len(), 1);
        assert_eq!(zones[0].mods.len(), 1, "只能读本 zone 的 modulator");
        assert_eq!(zones[0].mods[0].dest, GEN_VIBLFO_TO_PITCH as u8);
        assert_eq!(zones[0].mods[0].amount, 50.0);
    }

    #[test]
    fn preset_generator_filter_matches_spec() {
        assert!(!preset_generator_valid(GEN_START_ADDROFS));
        assert!(!preset_generator_valid(GEN_SAMPLE_MODES));
        assert!(!preset_generator_valid(GEN_OVERRIDING_ROOT_KEY));
        assert!(preset_generator_valid(GEN_ATTENUATION));
        assert!(preset_generator_valid(GEN_FILTER_FC));
        assert!(preset_generator_valid(GEN_MODENV_TO_PITCH));
    }
}
