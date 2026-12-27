//! 工程/MIDI 读写与保存时的工程资源保留。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use yinhe_core::{CoverArt, YinModel};
use yinhe_mixer::MixerParams;
use yinhe_yin::{MappingFile, ProjectFile, ProjectSoundFonts};

use crate::error::{CliError, CliResult};
use crate::util;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceFormat {
    Yin,
    Midi,
}

impl SourceFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Yin => "yin",
            Self::Midi => "midi",
        }
    }
}

pub struct LoadedProject {
    pub model: YinModel,
    pub format: SourceFormat,
    pub path: PathBuf,
    pub bytes_len: u64,
    pub load_elapsed: Duration,
    pub sf: ProjectSoundFonts,
    pub mixer: Option<MixerParams>,
    pub cover: Option<CoverArt>,
    pub revision: String,
    pub warnings: Vec<String>,
}

impl LoadedProject {
    pub fn load(path: &Path, encoding: yinhe_midi::MidiImportEncoding) -> CliResult<Self> {
        if !path.exists() {
            return Err(CliError::read(format!(
                "输入文件不存在: {}",
                path.display()
            )));
        }
        let bytes_len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let start = Instant::now();
        match ext.as_str() {
            "yin" => {
                let (model, sf, _mapping, mixer, cover) =
                    yinhe_yin::load_yin_with_sf_progress_preserve(path, |_| {}, true)
                        .map_err(map_yin_load_error)?;
                let revision = util::hash_file(path)?;
                let mut warnings = Vec::new();
                if model.audio_sources.is_empty()
                    && model.tracks.iter().any(|t| !t.audio_clips.is_empty())
                {
                    warnings.push("工程有音频片段但内嵌音频素材为空或损坏".to_string());
                }
                Ok(Self {
                    model,
                    format: SourceFormat::Yin,
                    path: path.to_path_buf(),
                    bytes_len,
                    load_elapsed: start.elapsed(),
                    sf,
                    mixer,
                    cover,
                    revision,
                    warnings,
                })
            }
            "mid" | "midi" => {
                let mut model = yinhe_midi::parse_file_with_encoding(path, encoding, |_| {})
                    .map_err(map_midi_load_error)?;
                let revision = util::hash_file(path)?;
                for (idx, track) in model.tracks.iter_mut().enumerate() {
                    let track = std::sync::Arc::make_mut(track);
                    track.uuid = util::deterministic_midi_uuid(&revision, idx);
                }
                Ok(Self {
                    model,
                    format: SourceFormat::Midi,
                    path: path.to_path_buf(),
                    bytes_len,
                    load_elapsed: start.elapsed(),
                    sf: ProjectSoundFonts::default(),
                    mixer: None,
                    cover: None,
                    revision,
                    warnings: Vec::new(),
                })
            }
            _ => Err(CliError::unsupported_format(format!(
                "不支持的文件格式（仅支持 .yin / .mid / .midi）: {}",
                path.display()
            ))),
        }
    }

    pub fn load_json(&self) -> Value {
        json!({
            "path": self.path.display().to_string(),
            "format": self.format.as_str(),
            "bytes": self.bytes_len,
            "method": match self.format {
                SourceFormat::Yin => "full_streaming_yin_load_with_metadata",
                SourceFormat::Midi => "full_midi_parse",
            },
            "elapsed_ms": self.load_elapsed.as_secs_f64() * 1000.0,
            "revision": self.revision,
        })
    }
}

pub fn map_yin_load_error(e: yinhe_yin::YinError) -> CliError {
    use yinhe_yin::YinError;
    match &e {
        YinError::Io(io)
            if matches!(
                io.kind(),
                std::io::ErrorKind::NotFound
                    | std::io::ErrorKind::PermissionDenied
                    | std::io::ErrorKind::InvalidData
            ) =>
        {
            CliError::read(format!("读取工程失败: {e}"))
        }
        YinError::BadMagic | YinError::BadVersion(_) | YinError::Truncated { .. } => {
            CliError::unsupported_format(format!("工程格式或版本不受支持: {e}"))
        }
        _ => CliError::read(format!("读取工程失败: {e}")),
    }
}

pub fn map_midi_load_error(e: yinhe_midi::MidiError) -> CliError {
    use yinhe_midi::MidiError;
    match e {
        MidiError::Io(io) => CliError::read(format!("读取 MIDI 失败: {io}")),
        MidiError::Parse(err) => CliError::unsupported_format(format!("MIDI 格式错误: {err}")),
        MidiError::TooManyTracks { total, max } => {
            CliError::unsupported_format(format!("MIDI 轨数超限: 共 {total} 条，超过上限 {max}"))
        }
        MidiError::Cancelled => CliError::unsupported_format("MIDI 操作已取消".to_string()),
    }
}

/// 根据当前模型构造保存用的 project.json / mapping.json，保留音色库覆盖、音频素材、混音段等。
pub fn build_save_files(
    model: &YinModel,
    sf: &ProjectSoundFonts,
    cover: Option<&CoverArt>,
) -> (ProjectFile, MappingFile) {
    let mut project = ProjectFile::from_meta_with_sf(&model.meta, sf.overrides.clone());
    project.cover = cover.cloned();
    let mut mapping = MappingFile::from_tracks(&model.tracks);
    mapping.channel_instruments = model.channel_instruments.clone();
    mapping.synth_params = model
        .synth_params
        .iter()
        .enumerate()
        .filter(|(_, p)| !p.is_default())
        .map(|(ch, p)| yinhe_yin::ChannelSynthParams {
            channel: ch.min(255) as u8,
            params: *p,
        })
        .collect();
    (project, mapping)
}

pub fn save_yin_document(
    model: &YinModel,
    path: &Path,
    sf: &ProjectSoundFonts,
    mixer: Option<&MixerParams>,
    cover: Option<&CoverArt>,
) -> CliResult<()> {
    let (project, mapping) = build_save_files(model, sf, cover);
    yinhe_yin::save_yin_with_files(model, path, &project, &mapping, mixer)
        .map_err(|e| CliError::read(format!("保存工程失败: {e}")))?;
    Ok(())
}

/// 保存工程后检查资源引用是否仍可解析。
pub fn project_preservation_report(model: &YinModel, sf: &ProjectSoundFonts) -> Value {
    let audio_sources = model.audio_sources.len();
    let mut audio_clips = 0usize;
    let mut unresolved_audio_refs = Vec::new();
    for track in &model.tracks {
        for clip in &track.audio_clips {
            audio_clips += 1;
            if !model.audio_sources.iter().any(|s| s.uuid == clip.source) {
                unresolved_audio_refs.push(json!({
                    "track": track.uuid,
                    "clip_id": clip.id,
                    "source": clip.source,
                }));
            }
        }
    }
    let sf_override_channels = sf.overrides.len();
    let sf_entries = sf
        .overrides
        .iter()
        .map(|o| {
            json!({
                "channel": o.channel,
                "entries": o.entries.iter().map(|e| json!({
                    "path": e.path,
                    "name": e.name,
                    "enabled": e.enabled,
                    "exists": Path::new(&e.path).exists(),
                })).collect::<Vec<_>>(),
            })
        })
        .collect::<Vec<_>>();
    json!({
        "audio_sources": audio_sources,
        "audio_clips": audio_clips,
        "unresolved_audio_refs": unresolved_audio_refs,
        "soundfont_override_channels": sf_override_channels,
        "soundfont_overrides": sf_entries,
        "mixer_preserved": true,
    })
}
