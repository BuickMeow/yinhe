//! Top-level save / load API.
//!
//! `save_yin(model, path)` and `load_yin(path)` are the public entry points.
//! `save_yin_bytes(model)` / `load_yin_bytes(bytes)` operate on memory
//! buffers (used by tests and for streaming).
//!
//! 段编解码分散在同目录子模块：`data_section`（meta + 音符流）、
//! `mixer_section`（混音台参数）、`audio_section`（内嵌音频素材）。

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use yinhe_core::{NoteLoader, ProjectMeta, TrackData, YinModel};
use yinhe_mixer::MixerParams;

use crate::audio_section::{decode_audio_section, encode_audio_section};
use crate::container::{Sections, pack, unpack};
use crate::data_section::{
    MetaPayload, TrackPayload, compress_data, encode_note_streams, open_note_streams,
};
use crate::error::{YinError, invalid_data};
use crate::mapping::MappingFile;
use crate::mirinae_section::{
    apply_mirinae_payload, decode_mirinae_section, encode_mirinae_section,
};
use crate::mixer_section::{decode_mixer_section, encode_mixer_section};
use crate::progress::YinProgress;
use crate::project_meta::{ProjectFile, SfChannelOverride};

/// `.yin` 完整加载结果（模型 / 音色库 / 映射 / 混音 / 封面）。
pub type LoadedYin = (
    YinModel,
    ProjectSoundFonts,
    MappingFile,
    Option<MixerParams>,
    Option<yinhe_core::CoverArt>,
);

/// 只读 `.yin` 头部的 `project.json`（未压缩、位于文件最前）。
///
/// 供音乐库/最近项目列表按专辑分组用：不解压音符段、不读 mapping/audio，
/// 内存只有几 KB。文件不在/不是 `.yin` 时返回错误，调用方跳过即可。
pub fn read_project_file(path: impl AsRef<Path>) -> Result<ProjectFile, YinError> {
    let mut file = std::fs::File::open(path.as_ref())?;
    let mut head = [0u8; 10];
    file.read_exact(&mut head)?;
    if &head[0..4] != crate::MAGIC {
        return Err(YinError::BadMagic);
    }
    let version = u16::from_le_bytes([head[4], head[5]]);
    if !crate::version_readable(version) {
        return Err(YinError::BadVersion(version));
    }
    let len = u32::from_le_bytes([head[6], head[7], head[8], head[9]]) as usize;
    // project.json 正常只有几 KB；限制上限防止损坏文件把内存吃满。
    if len > 64 * 1024 * 1024 {
        return Err(invalid_data("project.json 过大"));
    }
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf)?;
    Ok(serde_json::from_slice(&buf)?)
}

/// 只读 `.yin` 的 `mapping.json`（轨道树、音色库配置、视图状态）。
///
/// 与 [`read_project_file`] 一样不解压音符段：跳过 `project.json` 后只读
/// 第二段 JSON。供 Agent/CLI 在不加载 1 亿音符的情况下列出轨道。
pub fn read_mapping_file(path: impl AsRef<Path>) -> Result<MappingFile, YinError> {
    let mut file = std::fs::File::open(path.as_ref())?;
    let mut head = [0u8; 10];
    file.read_exact(&mut head)?;
    if &head[0..4] != crate::MAGIC {
        return Err(YinError::BadMagic);
    }
    let version = u16::from_le_bytes([head[4], head[5]]);
    if !crate::version_readable(version) {
        return Err(YinError::BadVersion(version));
    }
    let project_len = u32::from_le_bytes([head[6], head[7], head[8], head[9]]) as u64;
    file.seek(SeekFrom::Current(project_len as i64))?;
    let mut len_buf = [0u8; 4];
    file.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    // mapping.json 正常只有几十 KB；限制上限防止损坏文件把内存吃满。
    if len > 64 * 1024 * 1024 {
        return Err(invalid_data("mapping.json 过大"));
    }
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf)?;
    Ok(serde_json::from_slice(&buf)?)
}
/// SoundFont state attached to a project（每源通道覆盖）。
///
/// This is what `save_yin_with_sf` consumes and `load_yin_with_sf` returns.
/// 未列出的通道使用全局音色库。
#[derive(Debug, Clone, Default)]
pub struct ProjectSoundFonts {
    pub overrides: Vec<SfChannelOverride>,
}

// =========================================================
//  Save
// =========================================================

/// 原子写文件：同目录临时文件 + `sync_all` + rename 覆盖。
///
/// `std::fs::write` 会先截断目标文件再写，保存中途崩溃/断电/磁盘满会把
/// 原工程变成半截文件（旧内容也没了）。这里先写同目录临时文件（同一文件
/// 系统，rename 才是原子的），落盘后再 rename；目标路径要么保持旧内容，
/// 要么是完整的新内容。rename 失败（如 Windows 上目标被占用）时保留原文件。
pub fn write_file_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static NEXT_TMP: AtomicU64 = AtomicU64::new(0);
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path.file_name().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "保存路径缺少文件名")
    })?;
    let tmp = parent.join(format!(
        ".{}.{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        NEXT_TMP.fetch_add(1, Ordering::Relaxed)
    ));

    let write = || -> std::io::Result<()> {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        // 先把内容落盘，再让 rename 的元数据变更落盘；否则掉电后可能
        // 出现“文件已改名但内容为空”的典型 ext4/APFS 场景。
        file.sync_all()?;
        drop(file);
        verify_written(&tmp, bytes)?;
        std::fs::rename(&tmp, path)
    };

    let result = write();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return result;
    }
    // 目录项也要 fsync，rename 才能扛住掉电（Unix 有效；Windows 无对应语义）。
    #[cfg(unix)]
    if let Ok(dir) = std::fs::File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// 写后轻量校验：长度 + 首尾采样。
///
/// 不重读整个文件：大工程可达数 GB，读回会再花一次保存的时间；长度与首尾
/// 采样足以抓住截断/半写这类最常见失败。真丢位仍要靠文件系统与备份。
fn verify_written(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(path)?;
    let written = file.metadata()?.len();
    if written != bytes.len() as u64 {
        return Err(std::io::Error::other(format!(
            "保存校验失败：写入 {} 字节，预期 {} 字节",
            written,
            bytes.len()
        )));
    }
    if bytes.is_empty() {
        return Ok(());
    }
    const SAMPLE: usize = 64;
    let mut head = vec![0u8; bytes.len().min(SAMPLE)];
    file.read_exact(&mut head)?;
    if head != bytes[..head.len()] {
        return Err(std::io::Error::other("保存校验失败：文件头不一致"));
    }
    if bytes.len() > SAMPLE {
        let tail_len = SAMPLE.min(bytes.len());
        file.seek(SeekFrom::Start((bytes.len() - tail_len) as u64))?;
        let mut tail = vec![0u8; tail_len];
        file.read_exact(&mut tail)?;
        if tail != bytes[bytes.len() - tail_len..] {
            return Err(std::io::Error::other("保存校验失败：文件尾不一致"));
        }
    }
    Ok(())
}

/// Internal: serialize a model with optional SF state attached.
fn save_yin_bytes_inner(
    model: &YinModel,
    sf: Option<&ProjectSoundFonts>,
    on_progress: &mut dyn FnMut(YinProgress),
) -> Result<Vec<u8>, YinError> {
    // 1. project.json (with or without SF state)
    let project = match sf {
        Some(sf) => ProjectFile::from_meta_with_sf(&model.meta, sf.overrides.clone()),
        None => ProjectFile::from_meta(&model.meta),
    };
    let mut mapping = MappingFile::from_tracks(&model.tracks);
    mapping.channel_instruments = model.channel_instruments.clone();
    mapping.channel_drum_defaults = model.channel_drum_defaults.clone();
    mapping.synth_params = model
        .synth_params
        .iter()
        .enumerate()
        .filter(|(_, p)| !p.is_default())
        .map(|(ch, p)| crate::mapping::ChannelSynthParams {
            channel: ch.min(255) as u8,
            params: *p,
        })
        .collect();
    save_yin_bytes_with_files_inner(model, &project, &mapping, None, on_progress)
}

/// Internal: serialize with pre-built ProjectFile and MappingFile.
fn save_yin_bytes_with_files_inner(
    model: &YinModel,
    project: &ProjectFile,
    mapping: &MappingFile,
    mixer: Option<&MixerParams>,
    on_progress: &mut dyn FnMut(YinProgress),
) -> Result<Vec<u8>, YinError> {
    if let Some(reason) = &model.mirinae_load_error {
        return Err(YinError::CorruptMirinaeSection(reason.clone()));
    }
    let project_json = serde_json::to_vec_pretty(project)?;
    let mapping_json = serde_json::to_vec_pretty(mapping)?;

    // data 段：meta（conductor + tracks payload + 轨段表）+ 5 列音符流
    //（分帧 zstd）。音符 id 以 zigzag varint delta 落盘（段内独立，与轨段
    // 布局同序，压缩后近零开销），加载时保留。
    let (notes, segments) = encode_note_streams(model, model.meta.compression_level, on_progress)?;
    let meta = MetaPayload {
        conductor: (*model.conductor).clone(),
        // payload 按 model.tracks 顺序写，与音符流的 track 索引（model 索引）同空间；
        // 加载侧用 uuid 与 mapping 关联，不依赖 mapping 的存储顺序。
        // 曾经按 mapping.flat_tracks() 顺序写，而音符流仍是 model 索引，
        // 两个索引空间不一致，音轨顺序与 model 不同时保存→加载即错位。
        tracks: model
            .tracks
            .iter()
            .map(|t| TrackPayload {
                uuid: t.uuid.clone(),
                automation_lanes: t.automation_lanes.clone(),
                program_change: t.program_change.clone(),
                lyrics: t.lyrics.clone(),
                chord: t.chord.clone(),
            })
            .collect(),
        segments,
    };
    let data = compress_data(&meta, notes, model.meta.compression_level, on_progress)?;

    let mixer = mixer
        .map(|m| encode_mixer_section(m, model.meta.compression_level))
        .transpose()?;
    let audio = encode_audio_section(model, model.meta.compression_level)?;
    let cover = project
        .cover
        .as_ref()
        .map(crate::cover_section::encode_cover_section);
    let regions = encode_mirinae_section(model, model.meta.compression_level)?;
    let sysex = crate::sysex_section::encode_sysex_section(model, model.meta.compression_level)?;
    let orders = crate::order_section::encode_order_section(model, model.meta.compression_level)?;
    let bytes = pack(Sections {
        project_json,
        mapping_json,
        data,
        mixer,
        audio,
        cover,
        regions,
        regions_error: None,
        sysex,
        orders,
    });
    // 编码/压缩的临时缓冲已释放，把空闲页归还 OS（1.64 亿音符可降 RSS ~1GB）。
    yinhe_memtrace::purge_free_pages();
    Ok(bytes)
}

/// Serialize a `YinModel` to `.yin` bytes (no SoundFont state).
pub fn save_yin_bytes(model: &YinModel) -> Result<Vec<u8>, YinError> {
    save_yin_bytes_inner(model, None, &mut |_| {})
}

/// Serialize a `YinModel` plus its SoundFont state to `.yin` bytes.
pub fn save_yin_bytes_with_sf(
    model: &YinModel,
    sf: &ProjectSoundFonts,
) -> Result<Vec<u8>, YinError> {
    save_yin_bytes_inner(model, Some(sf), &mut |_| {})
}

/// Save a `YinModel` to a file at `path` (no SoundFont state).
pub fn save_yin(model: &YinModel, path: impl AsRef<Path>) -> Result<(), YinError> {
    let bytes = save_yin_bytes(model)?;
    write_file_atomic(path.as_ref(), &bytes)?;
    Ok(())
}

/// Save a `YinModel` plus its SoundFont state to a file at `path`.
pub fn save_yin_with_sf(
    model: &YinModel,
    path: impl AsRef<Path>,
    sf: &ProjectSoundFonts,
) -> Result<(), YinError> {
    let bytes = save_yin_bytes_with_sf(model, sf)?;
    write_file_atomic(path.as_ref(), &bytes)?;
    Ok(())
}

/// Save using pre-built `ProjectFile` and `MappingFile` (faithful round-trip).
pub fn save_yin_with_files(
    model: &YinModel,
    path: impl AsRef<Path>,
    project: &ProjectFile,
    mapping: &MappingFile,
    mixer: Option<&MixerParams>,
) -> Result<(), YinError> {
    save_yin_with_files_progress(model, path, project, mapping, mixer, |_| {})
}

/// `save_yin_with_files` + 进度回调（后台线程保存时用于驱动 UI 进度条）。
pub fn save_yin_with_files_progress(
    model: &YinModel,
    path: impl AsRef<Path>,
    project: &ProjectFile,
    mapping: &MappingFile,
    mixer: Option<&MixerParams>,
    mut on_progress: impl FnMut(YinProgress) + Send,
) -> Result<(), YinError> {
    let bytes = save_yin_bytes_with_files_inner(model, project, mapping, mixer, &mut on_progress)?;
    write_file_atomic(path.as_ref(), &bytes)?;
    Ok(())
}

// =========================================================
//  Load
// =========================================================

/// Internal: parse `.yin` bytes, returning model and the raw `ProjectFile`
/// (so callers can extract SF state if they want it).
fn load_yin_bytes_inner(
    bytes: &[u8],
    on_progress: &mut dyn FnMut(YinProgress),
    preserve_automation_duplicates: bool,
) -> Result<(YinModel, ProjectFile, MappingFile, Option<MixerParams>), YinError> {
    let (version, sections) = unpack(bytes)?;
    let mixer = sections.mixer.as_deref().and_then(decode_mixer_section);
    let audio_sources = sections
        .audio
        .as_deref()
        .map(decode_audio_section)
        .unwrap_or_default();
    let mut mirinae_load_error = sections.regions_error.clone();
    let mirinae_payload = match sections.regions.as_deref() {
        None => None,
        Some(section) => match decode_mirinae_section(section) {
            Ok(payload) => Some(payload),
            Err(reason) => {
                tracing::error!("MIRINAE 区域段无法读取，禁止覆盖原工程：{reason}");
                mirinae_load_error = Some(reason);
                None
            }
        },
    };

    let mut project: ProjectFile = serde_json::from_slice(&sections.project_json)?;
    project.cover = sections
        .cover
        .as_deref()
        .and_then(crate::cover_section::decode_cover_section);
    let mapping: MappingFile = serde_json::from_slice(&sections.mapping_json)?;

    let (model_data, mut note_streams) = open_note_streams(&sections.data, on_progress)?;

    // 按 payload 顺序（保存时的 model.tracks 顺序）重建 TrackData；
    // 音轨的 port/channel/元数据取自 mapping（uuid 关联），
    // 不再依赖 mapping 的存储顺序——mapping 的 ports/channels 嵌套分组
    // 无法表达 model 的全局音轨顺序（同 port 音轨必须连续存放）。
    let flat: Vec<(u8, u8, &crate::mapping::TrackMap)> = mapping.flat_tracks().collect();
    if flat.len() != model_data.tracks.len() {
        return Err(invalid_data(format!(
            "mapping has {} tracks but data has {}",
            flat.len(),
            model_data.tracks.len()
        )));
    }
    // 旧工程 solo 位迁移到单一静音位：任一组员 solo 时，原规则压过 mute，
    // 因此 muted = any_solo ? !soloed : muted。
    let any_legacy_solo = flat.iter().any(|(_, _, tm)| tm.soloed);
    let mut by_uuid: std::collections::HashMap<&str, (u8, u8, &crate::mapping::TrackMap)> =
        std::collections::HashMap::with_capacity(flat.len());
    for (port, channel, tm) in flat {
        by_uuid.insert(tm.uuid.as_str(), (port, channel, tm));
    }

    let mut tracks: Vec<Arc<TrackData>> = Vec::with_capacity(model_data.tracks.len());
    for payload in model_data.tracks {
        let Some(&(port, channel, tm)) = by_uuid.get(payload.uuid.as_str()) else {
            return Err(invalid_data(format!(
                "track UUID mismatch: mapping has no track with payload uuid {}",
                payload.uuid
            )));
        };
        let td = TrackData {
            uuid: tm.uuid.clone(),
            name: tm.name.clone(),
            color: tm.color,
            port,
            channel,
            channel_prefix: tm.channel_prefix,
            muted: migrate_legacy_track_muted(any_legacy_solo, tm.muted, tm.soloed),
            kind: tm.kind,
            folder_depth: tm.folder_depth,
            collapsed: tm.collapsed,
            audio_channel: tm.audio_channel,
            lc: tm.lc,
            audio_target: tm.audio_target,
            audio_clips: tm.audio_clips.clone(),
            clips: tm.clips.clone(),
            notes: Vec::new(), // notes loaded via NoteLoader
            automation_lanes: payload.automation_lanes,
            program_change: payload.program_change,
            lyrics: payload.lyrics,
            chord: payload.chord,
            tick_orders: Vec::new(),
            source_index: tm.source_index,
            source_end_tick: tm.source_end_tick,
        };
        tracks.push(Arc::new(td));
    }

    // A10 默认鼓通道：旧存档缺省（None）时补上 Standard Kit。
    // 历史工程用 bank_msb == 128 表示鼓，这里统一迁移成显式 is_drum。
    let mut channel_instruments = mapping.normalized_channel_instruments();
    if channel_instruments[9].is_none() {
        channel_instruments[9] = Some(yinhe_core::ChannelInstrument {
            bank_msb: 0,
            bank_lsb: 0,
            program: 0,
            is_drum: true,
        });
    }
    let channel_drum_defaults = mapping.normalized_channel_drum_defaults(&channel_instruments);
    let mut synth_params = vec![yinhe_types::SynthParams::default(); 256];
    for entry in &mapping.synth_params {
        synth_params[entry.channel as usize] = entry.params;
    }
    // 可选第 9 段：按轨道 UUID 恢复稀疏同 tick 秩序记录。
    if let Some(sec) = sections.orders.as_deref() {
        match crate::order_section::decode_order_section(sec) {
            Ok(payload) => crate::order_section::apply_order_section(&mut tracks, &payload),
            Err(e) => tracing::warn!("秩序段无法读取，忽略：{e}"),
        }
    }
    let mut model = YinModel {
        conductor: Arc::new(model_data.conductor),
        channel_instruments,
        channel_drum_defaults,
        synth_params,
        tracks,
        meta: ProjectMeta {
            name: project.name.clone(),
            artist: project.artist.clone(),
            description: project.description.clone(),
            ppq: project.ppq,
            compression_level: project.compression_level,
            default_bpm: project.default_bpm,
            default_time_sig: project.default_time_sig,
            album: project.album.clone(),
            album_artist: project.album_artist.clone(),
            genre: project.genre.clone(),
            year: project.year.clone(),
            track_no: project.track_no,
            disc_no: project.disc_no,
            copyright: project.copyright.clone(),
            artists: project.artists.clone(),
            work_time_secs: project.work_time_secs,
            language: project.language.clone(),
        },
        audio_sources,
        sysex_events: sections
            .sysex
            .as_deref()
            .and_then(
                |sec| match crate::sysex_section::decode_sysex_section(sec) {
                    Ok(events) => Some(events),
                    Err(e) => {
                        tracing::warn!("SysEx 段无法读取，忽略：{e}");
                        None
                    }
                },
            )
            .unwrap_or_default(),
        ..Default::default()
    };
    model.ensure_sysex_ids();
    // 流式加载：第一遍只解压 key 列统计每桶容量，第二遍 5 列同步解析直接
    // 喂 NoteLoader（id 已随流落盘，非 0 保留），finish 逐桶排序分块。
    let total_notes: u64 = model_data.segments.iter().map(|s| s.count as u64).sum();
    let mut key_progress = |p: YinProgress| {
        on_progress(YinProgress {
            stage: p.stage,
            fraction: p.fraction * 0.10,
        });
    };
    let key_counts = note_streams.key_counts(&mut key_progress)?;
    let mut loader = NoteLoader::new(model.tracks.len(), model.next_note_id, key_counts);
    let mut feed_progress = |p: YinProgress| {
        on_progress(YinProgress {
            stage: p.stage,
            fraction: 0.10 + p.fraction * 0.75,
        });
    };
    note_streams.feed(&model_data.segments, &mut loader, &mut feed_progress)?;
    loader.finish_with_progress(&mut model, |done| {
        on_progress(YinProgress {
            stage: crate::YinProgressStage::Resort,
            fraction: done as f32 / total_notes.max(1) as f32,
        });
    });
    if let Some(payload) = mirinae_payload
        && let Err(reason) = apply_mirinae_payload(&mut model, payload)
    {
        tracing::error!("MIRINAE 区域数据不可用，禁止覆盖原工程：{reason}");
        mirinae_load_error = Some(reason);
    }
    model.mirinae_load_error = mirinae_load_error;
    // v10 → v11：旧内置 ChannelInstrument 参数 lane 收敛为原生 MIDI target，
    // RPN/NRPN 参数号改为标准 14-bit 编码，并把旧 RPN0 半音值域重编码为 14-bit。
    // 仅 v10 需要迁移；v11/v12 已是新编码，不能重复迁移。
    if version == 10 {
        model.migrate_v10_automation_targets();
    }
    // 自动化事件 id 不落盘：加载后统一发号（会话内身份，选择集/undo 用）。
    if preserve_automation_duplicates {
        model.renumber_automation_ids_keep_duplicates();
    } else {
        model.renumber_automation_ids();
    }
    // loader 已写回完整统计与有序桶，只需刷新 tempo map 并让缓存消费者
    // 知道所有 key 都换了内容；不再全量重扫/排序。
    model.refresh_tempo_map();
    model.bump_all_note_revisions();
    // 片段 id 发号器推进到已用最大值 +1（避免新建片段撞 id）。
    model.next_audio_clip_id = model
        .tracks
        .iter()
        .flat_map(|t| t.audio_clips.iter().map(|c| c.id))
        .max()
        .map(|m| m.saturating_add(1))
        .unwrap_or(1);
    // 流式加载的帧缓冲/装载临时内存已释放，把空闲页归还 OS。
    yinhe_memtrace::purge_free_pages();
    Ok((model, project, mapping, mixer))
}

/// 旧工程轨道 solo 位 → 单一静音位。任一组员 solo 时旧规则压过 mute，
/// 因此 `muted = !soloed`；否则原样保留 `muted`。
fn migrate_legacy_track_muted(any_solo: bool, muted: bool, soloed: bool) -> bool {
    if any_solo { !soloed } else { muted }
}

/// Parse `.yin` bytes into a `YinModel` (SoundFont state, if any, is dropped).
pub fn load_yin_bytes(bytes: &[u8]) -> Result<YinModel, YinError> {
    let (model, _project, _mapping, _mixer) = load_yin_bytes_inner(bytes, &mut |_| {}, false)?;
    Ok(model)
}

/// Parse `.yin` bytes into a `YinModel` and its SoundFont state.
///
/// For files written before SF persistence, `ProjectSoundFonts` will be
/// `default()` (mode = false, overrides empty).
pub fn load_yin_bytes_with_sf(
    bytes: &[u8],
) -> Result<(YinModel, ProjectSoundFonts, MappingFile), YinError> {
    let (model, project, mapping, _mixer) = load_yin_bytes_inner(bytes, &mut |_| {}, false)?;
    let sf = ProjectSoundFonts {
        overrides: project.sf_channel_overrides,
    };
    Ok((model, sf, mapping))
}

/// Load a `.yin` file from `path` (SoundFont state, if any, is dropped).
pub fn load_yin(path: impl AsRef<Path>) -> Result<YinModel, YinError> {
    let bytes = std::fs::read(path.as_ref())?;
    load_yin_bytes(&bytes)
}

/// Load a `.yin` file from `path`, returning the model and its SoundFont state.
pub fn load_yin_with_sf(
    path: impl AsRef<Path>,
) -> Result<
    (
        YinModel,
        ProjectSoundFonts,
        MappingFile,
        Option<MixerParams>,
    ),
    YinError,
> {
    let (model, sf, mapping, mixer, _cover) = load_yin_with_sf_progress(path, |_| {})?;
    Ok((model, sf, mapping, mixer))
}

/// `load_yin_with_sf` + 进度回调（后台线程加载时用于驱动 UI 进度条）。
pub fn load_yin_with_sf_progress(
    path: impl AsRef<Path>,
    mut on_progress: impl FnMut(YinProgress) + Send,
) -> Result<LoadedYin, YinError> {
    load_yin_with_sf_progress_preserve(path, &mut on_progress, false)
}

/// 同 [`load_yin_with_sf_progress`]，但可选择保留同一自动化 lane 同 tick 的
/// 重复事件（CLI 往返保真用）；普通桌面加载保持去重不变量。
pub fn load_yin_with_sf_progress_preserve(
    path: impl AsRef<Path>,
    mut on_progress: impl FnMut(YinProgress) + Send,
    preserve_automation_duplicates: bool,
) -> Result<LoadedYin, YinError> {
    let bytes = std::fs::read(path.as_ref())?;
    let (model, project, mapping, mixer) =
        load_yin_bytes_inner(&bytes, &mut on_progress, preserve_automation_duplicates)?;
    let sf = ProjectSoundFonts {
        overrides: project.sf_channel_overrides,
    };
    Ok((model, sf, mapping, mixer, project.cover))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::container::{Sections, pack};

    /// 只读元数据入口不得解压 data 段：即使 data 是垃圾字节也能读到
    /// project/mapping。这是 `--inspect` 能安全用于 1 亿音符工程的前提。
    #[test]
    fn reads_project_and_mapping_without_touching_data() {
        let bytes = pack(Sections {
            project_json: br#"{"version":3,"name":"Demo","artist":"","description":"","ppq":480,"compression_level":3,"default_bpm":120.0,"default_time_sig":[4,2]}"#.to_vec(),
            mapping_json: br#"{"version":1,"ports":[{"port":0,"channels":[{"channel":0,"tracks":[{"uuid":"u1","name":"Lead"}]}]}]}"#.to_vec(),
            data: vec![0xFF; 4096],
            mixer: None,
            audio: None,
            cover: None,
            regions: None,
            regions_error: None,
            sysex: None,
            orders: None,
        });
        let dir = std::env::temp_dir().join(format!(
            "yinhe-io-meta-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("demo.yin");
        std::fs::write(&path, bytes).expect("write yin");

        let project = read_project_file(&path).expect("read project.json");
        assert_eq!(project.name, "Demo");
        assert_eq!(project.ppq, 480);

        let mapping = read_mapping_file(&path).expect("read mapping.json");
        assert_eq!(mapping.ports[0].channels[0].tracks[0].name, "Lead");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_solo_flags_migrate_into_mute_bits() {
        // 有 solo：只有原 solo 轨发声，其余全部静音（压过原 mute）。
        assert!(migrate_legacy_track_muted(true, false, false));
        assert!(migrate_legacy_track_muted(true, true, false));
        assert!(!migrate_legacy_track_muted(true, true, true));
        // 无 solo：保留原 mute。
        assert!(migrate_legacy_track_muted(false, true, false));
        assert!(!migrate_legacy_track_muted(false, false, false));
    }
}

#[cfg(test)]
mod verify_tests {
    use super::*;

    #[test]
    fn verify_accepts_exact_write_and_rejects_truncation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("payload.bin");
        let bytes: Vec<u8> = (0..300u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        verify_written(&path, &bytes).expect("完整文件应通过");

        // 截断 1 字节：长度与尾采样都应对不上。
        std::fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
        assert!(verify_written(&path, &bytes).is_err());

        // 同长度但尾部被改：尾采样应发现。
        let mut corrupted = bytes.clone();
        *corrupted.last_mut().unwrap() ^= 0xFF;
        std::fs::write(&path, &corrupted).unwrap();
        assert!(verify_written(&path, &bytes).is_err());
    }

    /// 校验失败不能动原文件：原子写的失败路径必须保留旧内容。
    #[test]
    fn failed_verify_keeps_original_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("project.yin");
        std::fs::write(&path, b"original").unwrap();

        let tmp = dir.path().join("half.tmp");
        std::fs::write(&tmp, b"short").unwrap();
        assert!(verify_written(&tmp, b"expected-longer").is_err());
        // 调用方只删 tmp；原文件未被触碰。
        std::fs::remove_file(&tmp).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
    }
}
