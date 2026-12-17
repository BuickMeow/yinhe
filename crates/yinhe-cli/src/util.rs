//! 公共小工具：哈希、时间换算、输出路径校验与原子写。

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{CliError, CliResult};

pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in bytes {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

pub fn revision_of_bytes(bytes: &[u8]) -> String {
    format!("{:016x}", fnv1a64(bytes))
}

/// 为来自 .mid 的轨道生成跨进程稳定的 UUID（同一文件内容+轨序稳定）。
pub fn deterministic_midi_uuid(revision_hex: &str, index: usize) -> String {
    let seed_a = fnv1a64(format!("{revision_hex}:track:{index}").as_bytes());
    let seed_b = fnv1a64(format!("yinhe-cli-track:{index}:{revision_hex}").as_bytes());
    let bytes = [
        (seed_a >> 56) as u8,
        (seed_a >> 48) as u8,
        (seed_a >> 40) as u8,
        (seed_a >> 32) as u8,
        (seed_a >> 24) as u8,
        (seed_a >> 16) as u8,
        (seed_a >> 8) as u8,
        seed_a as u8,
        (seed_b >> 56) as u8,
        (seed_b >> 48) as u8,
        (seed_b >> 40) as u8,
        (seed_b >> 32) as u8,
        (seed_b >> 24) as u8,
        (seed_b >> 16) as u8,
        (seed_b >> 8) as u8,
        seed_b as u8,
    ];
    let mut b = bytes;
    b[6] = (b[6] & 0x0F) | 0x40;
    b[8] = (b[8] & 0x3F) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

pub fn hash_file(path: &Path) -> CliResult<String> {
    let mut file = std::fs::File::open(path)
        .map_err(|e| CliError::read(format!("无法打开 {}: {e}", path.display())))?;
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| CliError::read(format!("读取 {} 失败: {e}", path.display())))?;
        if n == 0 {
            break;
        }
        for b in &buf[..n] {
            hash ^= u64::from(*b);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    Ok(format!("{hash:016x}"))
}

pub fn normalize_path_for_compare(path: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(path) {
        return c;
    }
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    let name = path.file_name();
    match (parent, name) {
        (Some(parent), Some(name)) => {
            let p = std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
            p.join(name)
        }
        _ => path.to_path_buf(),
    }
}

pub fn same_file(a: &Path, b: &Path) -> bool {
    normalize_path_for_compare(a) == normalize_path_for_compare(b)
}

/// 写操作默认另存：拒绝覆盖输入文件与已存在的输出。
pub fn ensure_new_output(output: &Path, input: Option<&Path>) -> CliResult<()> {
    if output.exists() {
        return Err(CliError::output_exists(
            format!("输出文件已存在，拒绝覆盖: {}", output.display()),
            &output.display().to_string(),
        ));
    }
    if let Some(input) = input
        && same_file(output, input)
    {
        return Err(CliError::output_exists(
            format!("输出路径与输入相同，拒绝覆盖输入: {}", output.display()),
            &output.display().to_string(),
        ));
    }
    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| CliError::read(format!("无法创建输出目录 {}: {e}", parent.display())))?;
    }
    Ok(())
}

pub fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> CliResult<()> {
    static NEXT_TMP: AtomicU64 = AtomicU64::new(0);
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| CliError::argument(format!("输出路径缺少文件名: {}", path.display())))?;
    let tmp = parent.join(format!(
        ".{}.{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        NEXT_TMP.fetch_add(1, Ordering::Relaxed)
    ));
    let write = || -> std::io::Result<()> {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        if std::fs::metadata(&tmp)?.len() != bytes.len() as u64 {
            return Err(std::io::Error::other("写入长度校验失败"));
        }
        std::fs::rename(&tmp, path)
    };
    match write() {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(CliError::read(format!("写入 {} 失败: {e}", path.display())))
        }
    }
}

pub fn content_end_tick(model: &yinhe_core::YinModel) -> u32 {
    model
        .tick_length
        .max(u64::from(model.content_end_tick()))
        .min(u64::from(u32::MAX)) as u32
}

pub fn duration_seconds(model: &yinhe_core::YinModel, end_tick: u32) -> f64 {
    model.tempo_map.tick_to_seconds(u64::from(end_tick))
}

pub fn tick_seconds(model: &yinhe_core::YinModel, tick: u32) -> f64 {
    model.tempo_map.tick_to_seconds(u64::from(tick))
}

pub fn track_kind_str(kind: yinhe_core::TrackKind) -> &'static str {
    match kind {
        yinhe_core::TrackKind::Midi => "midi",
        yinhe_core::TrackKind::Audio => "audio",
        yinhe_core::TrackKind::Folder => "folder",
        yinhe_core::TrackKind::Master => "master",
    }
}

pub fn raw_cc_value(normalized: f32) -> u16 {
    (normalized.clamp(0.0, 1.0) * 127.0).round() as u16
}

pub fn raw_pb_value(normalized: f32) -> u16 {
    (normalized.clamp(0.0, 1.0) * 16383.0).round() as u16
}

pub fn rpn_max(parameter: u16) -> f32 {
    match parameter {
        2 => 127.0,
        _ => 16383.0,
    }
}

pub fn raw_rpn_value(normalized: f32, parameter: u16) -> u16 {
    let max = rpn_max(parameter);
    (normalized.clamp(0.0, 1.0) * max).round() as u16
}

pub fn parse_encoding(value: &str) -> CliResult<yinhe_midi::MidiImportEncoding> {
    use yinhe_midi::MidiImportEncoding::*;
    let v = value
        .trim()
        .to_ascii_lowercase()
        .replace(['_', '-', ' '], "");
    let enc = match v.as_str() {
        "utf8" => Utf8,
        "gbk" | "gb2312" | "gb18030" => Gbk,
        "big5" => Big5,
        "shiftjis" | "sjis" | "cp932" => ShiftJis,
        "eucjp" => EucJp,
        "iso2022jp" => Iso2022Jp,
        "euckr" => EucKr,
        "windows1250" | "cp1250" => Windows1250,
        "windows1251" | "cp1251" => Windows1251,
        "windows1252" | "cp1252" | "latin1" => Windows1252,
        "windows1253" | "cp1253" => Windows1253,
        "windows1254" | "cp1254" => Windows1254,
        "windows1255" | "cp1255" => Windows1255,
        "windows1256" | "cp1256" => Windows1256,
        "windows1257" | "cp1257" => Windows1257,
        "windows1258" | "cp1258" => Windows1258,
        "iso88592" | "latin2" => Iso8859_2,
        "iso88593" => Iso8859_3,
        "iso88594" | "latin4" => Iso8859_4,
        "iso88595" => Iso8859_5,
        "iso88596" => Iso8859_6,
        "iso88597" => Iso8859_7,
        "iso88598" => Iso8859_8,
        "iso885910" => Iso8859_10,
        "iso885913" => Iso8859_13,
        "iso885914" => Iso8859_14,
        "iso885915" | "latin9" => Iso8859_15,
        "iso885916" => Iso8859_16,
        "koi8r" => Koi8R,
        "koi8u" => Koi8U,
        "macintosh" | "macroman" => Macintosh,
        "ibm866" | "cp866" => Ibm866,
        _ => {
            return Err(CliError::argument(format!(
                "不支持的文本编码: {value}（可用: utf8, gbk, big5, shift_jis, windows1252, ...）"
            )));
        }
    };
    Ok(enc)
}

pub fn encoding_name(enc: yinhe_midi::MidiImportEncoding) -> &'static str {
    use yinhe_midi::MidiImportEncoding::*;
    match enc {
        Utf8 => "utf8",
        Gbk => "gbk",
        Big5 => "big5",
        ShiftJis => "shift_jis",
        EucJp => "euc_jp",
        Iso2022Jp => "iso2022_jp",
        EucKr => "euc_kr",
        Windows1250 => "windows1250",
        Windows1251 => "windows1251",
        Windows1252 => "windows1252",
        Windows1253 => "windows1253",
        Windows1254 => "windows1254",
        Windows1255 => "windows1255",
        Windows1256 => "windows1256",
        Windows1257 => "windows1257",
        Windows1258 => "windows1258",
        Iso8859_2 => "iso8859_2",
        Iso8859_3 => "iso8859_3",
        Iso8859_4 => "iso8859_4",
        Iso8859_5 => "iso8859_5",
        Iso8859_6 => "iso8859_6",
        Iso8859_7 => "iso8859_7",
        Iso8859_8 => "iso8859_8",
        Iso8859_10 => "iso8859_10",
        Iso8859_13 => "iso8859_13",
        Iso8859_14 => "iso8859_14",
        Iso8859_15 => "iso8859_15",
        Iso8859_16 => "iso8859_16",
        Koi8R => "koi8_r",
        Koi8U => "koi8_u",
        Macintosh => "macintosh",
        Ibm866 => "ibm866",
    }
}

pub fn parse_time_sig(value: &str) -> CliResult<(u8, u8)> {
    let Some((num, den)) = value.split_once('/') else {
        return Err(CliError::argument(format!(
            "拍号格式应为 numerator/denominator: {value}"
        )));
    };
    let numerator: u8 = num
        .parse()
        .map_err(|_| CliError::argument(format!("无效拍号分子: {value}")))?;
    let denominator: u32 = den
        .parse()
        .map_err(|_| CliError::argument(format!("无效拍号分母: {value}")))?;
    if numerator == 0 || denominator == 0 || !denominator.is_power_of_two() {
        return Err(CliError::argument(format!("无效拍号: {value}")));
    }
    let den_pow = denominator.trailing_zeros();
    if den_pow > 255 {
        return Err(CliError::argument(format!("无效拍号分母: {value}")));
    }
    Ok((numerator, den_pow as u8))
}

pub fn time_sig_text(time_sig: (u8, u8)) -> String {
    format!(
        "{}/{}",
        time_sig.0,
        1u32.checked_shl(u32::from(time_sig.1)).unwrap_or(1)
    )
}
