//! 受控离线音频渲染：不依赖实时音频设备和插件宿主，用当前工程模型、
//! 混音台参数和每通道音色库直接渲染 WAV。
//!
//! 支持单来源直接输出，以及多来源“独立路由隔离渲染 + 统一最终总线相加 +
//! 单次限幅”的整曲合成导出。含插件/冻结等尚未在离线路径复现的混音内容
//! 应由预检阻止，不进入本模块。

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use yinhe_core::YinModel;
use yinhe_dsp::dsp::limiter::VolumeLimiter;
use yinhe_mixer::MixerParams;
use yinhe_types::Interpolation;

use crate::engine::AudioEngine;
use crate::export::{ExportError, WavBitDepth, write_samples};
use crate::spawn::AudioCommand;

const STEREO_CHANNELS: usize = 2;
/// 尾音渲染安全上限（秒），避免卡死声部让导出无限循环。
const MAX_TAIL_SECONDS: f64 = 30.0;

static NEXT_RENDER_TMP: AtomicU64 = AtomicU64::new(1);

/// 离线渲染的单个来源。
#[derive(Clone)]
pub struct OfflineAudioSource {
    pub model: Arc<YinModel>,
    /// 已按独立工程加载规则修复后的混音参数。
    pub mixer: MixerParams,
    /// 解析后的每源通道音色库路径（空列表 = 无音色库/静音）。
    pub sf_configs: Vec<(u8, Vec<String>)>,
    /// 在统一时间轴上的对齐起点（基准 PPQ tick）。
    pub alignment_origin: u32,
}

/// 离线渲染选项。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OfflineAudioRenderOptions {
    pub sample_rate: u32,
    pub bit_depth: WavBitDepth,
}

/// 解析某模型的每通道有效音色库配置：工程覆盖优先，其次全局列表，
/// 都为空时回退内置音色库；结果只包含当前布局激活的 MIDI 通道。
///
/// `project_overrides` 的路径列表应已按启用状态过滤；全禁用会作为空列表
/// 传入并触发内置回退（与界面/实时引擎一致）。
pub fn resolve_model_sf_configs(
    model: &YinModel,
    project_overrides: &[(u8, Vec<String>)],
    global_paths: &[String],
    builtin_path: Option<&str>,
) -> Vec<(u8, Vec<String>)> {
    let layout = crate::spawn::channels_for_model(model);
    let channel_count = layout.num_channels().min(256);
    let mut result = Vec::new();
    for ch_raw in 0..channel_count {
        let ch = ch_raw as u8;
        if !layout.is_active(ch as usize) {
            continue;
        }
        let paths = match project_overrides.iter().find(|(c, _)| *c == ch) {
            Some((_, paths)) => paths.clone(),
            None => global_paths.to_vec(),
        };
        let paths = if paths.is_empty() {
            builtin_path.map(str::to_string).into_iter().collect()
        } else {
            paths
        };
        result.push((ch, paths));
    }
    result
}

/// 生成按位深写盘的临时文件名（与目标同目录，保证 rename 原子发布）。
fn sibling_temp_path(target: &Path, tag: &str) -> PathBuf {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("export");
    let seq = NEXT_RENDER_TMP.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(".{name}.{}.{seq}.{tag}", std::process::id()))
}

/// 登记临时文件并在离开作用域时清理未发布的残留。
#[derive(Default)]
struct TempPaths {
    paths: Vec<PathBuf>,
}

impl TempPaths {
    fn track(&mut self, path: PathBuf) -> PathBuf {
        self.paths.push(path.clone());
        path
    }

    fn disarm(&mut self, path: &Path) {
        if let Some(pos) = self.paths.iter().position(|p| p == path) {
            self.paths.remove(pos);
        }
    }
}

impl Drop for TempPaths {
    fn drop(&mut self) {
        for path in &self.paths {
            let _ = std::fs::remove_file(path);
        }
    }
}

struct WavSink {
    writer: hound::WavWriter<BufWriter<File>>,
    bit_depth: WavBitDepth,
    /// None = 不启用最终限幅（来源分轨只写主输出与来源内处理）。
    limiter: Option<VolumeLimiter>,
}

impl WavSink {
    fn create(path: &Path, bit_depth: WavBitDepth, sample_rate: u32) -> Result<Self, ExportError> {
        Self::create_with_limiter(
            path,
            bit_depth,
            sample_rate,
            Some(VolumeLimiter::new(sample_rate)),
        )
    }

    /// 不挂最终限幅器的 WAV 输出（按来源分轨用；调用方负责语义边界）。
    fn create_unlimited(
        path: &Path,
        bit_depth: WavBitDepth,
        sample_rate: u32,
    ) -> Result<Self, ExportError> {
        Self::create_with_limiter(path, bit_depth, sample_rate, None)
    }

    fn create_with_limiter(
        path: &Path,
        bit_depth: WavBitDepth,
        sample_rate: u32,
        limiter: Option<VolumeLimiter>,
    ) -> Result<Self, ExportError> {
        let spec = hound::WavSpec {
            channels: STEREO_CHANNELS as u16,
            sample_rate,
            bits_per_sample: match bit_depth {
                WavBitDepth::Bit16 => 16,
                WavBitDepth::Bit24 => 24,
                WavBitDepth::Bit32Float => 32,
            },
            sample_format: match bit_depth {
                WavBitDepth::Bit32Float => hound::SampleFormat::Float,
                _ => hound::SampleFormat::Int,
            },
        };
        let writer = hound::WavWriter::create(path, spec).map_err(ExportError::from)?;
        Ok(Self {
            writer,
            bit_depth,
            limiter,
        })
    }

    fn write_block(&mut self, block: &mut [f32]) -> Result<(), ExportError> {
        if let Some(limiter) = self.limiter.as_mut() {
            limiter.limit(block);
        }
        write_samples(&mut self.writer, block, self.bit_depth)?;
        Ok(())
    }

    /// 收尾补上限幅器前瞻延迟线残留并完成 WAV 头写盘。
    fn finalize(mut self) -> Result<(), ExportError> {
        if let Some(limiter) = self.limiter.as_mut() {
            let latency = limiter.latency_frames();
            let mut buf = vec![0.0f32; latency * STEREO_CHANNELS];
            let frames = limiter.flush(&mut buf);
            if frames > 0 {
                write_samples(
                    &mut self.writer,
                    &buf[..frames * STEREO_CHANNELS],
                    self.bit_depth,
                )?;
            }
        }
        self.writer.finalize()?;
        Ok(())
    }
}

fn build_engine(source: &OfflineAudioSource, sample_rate: u32) -> Result<AudioEngine, ExportError> {
    let layout = crate::spawn::channels_for_model(&source.model);
    let mut engine = AudioEngine::new(sample_rate, layout);
    engine.set_interpolation(Interpolation::Linear);
    engine.handle_command(AudioCommand::LoadModel {
        model: Arc::clone(&source.model),
    });
    engine.set_mixer_params(source.mixer.clone());
    for (channels, paths) in crate::audio_renderer::group_sf_configs(&source.sf_configs) {
        if paths.is_empty() {
            // 空路径 = 明确清空该通道音色槽位（无音色库时静音）。
            continue;
        }
        let mut denses: Vec<u32> = Vec::new();
        for ch in channels {
            let dense = engine.channel_layout.dense_for(ch as usize);
            if dense != u32::MAX
                && (dense as usize) < yinhe_synth::MAX_CHANNELS
                && !denses.contains(&dense)
            {
                denses.push(dense);
            }
        }
        if denses.is_empty() {
            continue;
        }
        let path_bufs: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
        engine
            .synth
            .cpu_synth
            .load_dense_soundfonts_many(&denses, &path_bufs)
            .map_err(ExportError::Render)?;
    }
    for audio_source in &source.model.audio_sources {
        let decoded = crate::audio_source::decode_audio(&audio_source.data, sample_rate)
            .map_err(ExportError::Render)?;
        engine
            .plugins
            .audio_sources
            .insert(audio_source.uuid.clone(), Arc::new(decoded));
    }
    engine.sync_track_lc_routing();
    Ok(engine)
}

/// 渲染单个来源：主内容 + 自然尾音，逐块交给 `on_block`（交错立体声 f32）。
/// 返回写入的总帧数。不应用最终限幅，由调用方在最终总线统一处理。
fn render_source_blocks(
    source: &OfflineAudioSource,
    sample_rate: u32,
    mut on_block: impl FnMut(&mut [f32]) -> Result<(), ExportError>,
    mut on_progress: impl FnMut(f32),
    cancel: &AtomicBool,
) -> Result<u64, ExportError> {
    on_progress(0.0);
    if cancel.load(Ordering::Relaxed) {
        return Err(ExportError::Cancelled);
    }
    let mut engine = build_engine(source, sample_rate)?;
    let main_duration = engine.duration_samples();
    if !engine.model_loaded() || main_duration == 0 {
        on_progress(1.0);
        return Ok(0);
    }
    engine.handle_command(AudioCommand::Play { from_sample: 0 });
    engine.export.export_mode = true;
    engine.mix.mixer.set_master_sample_tap_enabled(false);
    let chunk_frames = crate::engine::ENGINE_BLOCK_FRAMES;
    let mut buf = vec![0.0f32; chunk_frames * STEREO_CHANNELS];
    let max_tail_samples = (MAX_TAIL_SECONDS * sample_rate as f64) as u64;
    let mut rendered = 0u64;
    let mut tail_rendered = 0u64;

    while rendered < main_duration {
        if cancel.load(Ordering::Relaxed) {
            return Err(ExportError::Cancelled);
        }
        let n = ((main_duration - rendered) as usize).min(chunk_frames);
        let block = &mut buf[..n * STEREO_CHANNELS];
        engine.render(block);
        on_block(block)?;
        rendered += n as u64;
        on_progress((rendered as f32 / main_duration as f32 * 0.9).min(0.9));
    }

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(ExportError::Cancelled);
        }
        if tail_rendered >= max_tail_samples {
            break;
        }
        if tail_rendered == 0 && engine.voice_count() == 0 && !engine.has_active_plugins() {
            break;
        }
        let remaining = (max_tail_samples - tail_rendered) as usize;
        let n = remaining.min(chunk_frames);
        let block = &mut buf[..n * STEREO_CHANNELS];
        engine.render(block);
        on_block(block)?;
        tail_rendered += n as u64;
        let tail_frac = tail_rendered as f32 / max_tail_samples as f32;
        on_progress(0.9 + tail_frac * 0.09);
        if engine.voice_count() == 0 && !engine.has_active_plugins() {
            break;
        }
    }
    on_progress(1.0);
    Ok(rendered + tail_rendered)
}

fn align_offset_frames(source: &OfflineAudioSource, sample_rate: u32) -> u64 {
    if source.alignment_origin == 0 {
        return 0;
    }
    let seconds = source
        .model
        .tempo_map
        .tick_to_seconds(u64::from(source.alignment_origin));
    (seconds * f64::from(sample_rate)).round().max(0.0) as u64
}

struct RawStream {
    reader: BufReader<File>,
    start_frame: u64,
    frames: u64,
}

fn write_raw_block(
    writer: &mut impl Write,
    raw_bytes: &mut Vec<u8>,
    block: &[f32],
) -> Result<(), ExportError> {
    raw_bytes.clear();
    raw_bytes.reserve(block.len() * 4);
    for &sample in block {
        raw_bytes.extend_from_slice(&sample.to_le_bytes());
    }
    writer
        .write_all(raw_bytes)
        .map_err(|e| ExportError::Io(e.to_string()))
}

fn render_source_raw_file(
    source: &OfflineAudioSource,
    raw_path: &Path,
    sample_rate: u32,
    mut on_progress: impl FnMut(f32),
    cancel: &AtomicBool,
) -> Result<(u64, u64), ExportError> {
    let file = File::create(raw_path).map_err(|e| ExportError::Io(e.to_string()))?;
    let mut writer = BufWriter::new(file);
    let mut raw_bytes = Vec::new();
    let frames = render_source_blocks(
        source,
        sample_rate,
        |block| write_raw_block(&mut writer, &mut raw_bytes, block),
        &mut on_progress,
        cancel,
    )?;
    writer.flush().map_err(|e| ExportError::Io(e.to_string()))?;
    drop(writer);
    Ok((align_offset_frames(source, sample_rate), frames))
}

/// 从会话来源渲染整曲 WAV。
///
/// 单来源且无对齐偏移时直接渲染到临时 WAV 并原子发布；多来源（或带对齐偏移）
/// 先各自渲染为临时浮点 PCM，按对齐起点在统一总线相加，再统一限幅写 WAV。
/// 取消或失败会清理所有临时文件，不发布半成品。
pub fn render_session_mix_to_wav(
    sources: &[OfflineAudioSource],
    path: &Path,
    options: OfflineAudioRenderOptions,
    mut on_progress: impl FnMut(f32),
    cancel: Arc<AtomicBool>,
) -> Result<(), ExportError> {
    if sources.is_empty() {
        return Err(ExportError::Render("没有可导出的音频来源".into()));
    }
    let mut temps = TempPaths::default();
    let sample_rate = options.sample_rate;

    if sources.len() == 1 && sources[0].alignment_origin == 0 {
        let tmp = temps.track(sibling_temp_path(path, "tmp.wav"));
        let mut sink = WavSink::create(&tmp, options.bit_depth, sample_rate)?;
        let frames = render_source_blocks(
            &sources[0],
            sample_rate,
            |block| sink.write_block(block),
            &mut on_progress,
            &cancel,
        )?;
        if frames == 0 {
            return Err(ExportError::Render("歌曲时长为零，没有可导出的内容".into()));
        }
        sink.finalize()?;
        temps.disarm(&tmp);
        if let Err(e) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(ExportError::Io(e.to_string()));
        }
        on_progress(1.0);
        return Ok(());
    }

    let render_phase = 0.8f32;
    let source_count = sources.len();
    let mut rendered: Vec<(PathBuf, u64, u64)> = Vec::with_capacity(source_count);
    for (idx, source) in sources.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(ExportError::Cancelled);
        }
        let raw_path = temps.track(sibling_temp_path(path, &format!("source-{idx}.f32")));
        let base = idx as f32 / source_count as f32 * render_phase;
        let span = render_phase / source_count as f32;
        let (offset, frames) = {
            let progress = &mut on_progress;
            render_source_raw_file(
                source,
                &raw_path,
                sample_rate,
                |fraction| progress(base + fraction * span),
                &cancel,
            )?
        };
        rendered.push((raw_path, offset, frames));
    }

    let total_frames = rendered
        .iter()
        .filter(|(_, _, frames)| *frames > 0)
        .map(|(_, offset, frames)| offset.saturating_add(*frames))
        .max()
        .unwrap_or(0);
    if total_frames == 0 {
        return Err(ExportError::Render("歌曲时长为零，没有可导出的内容".into()));
    }

    let mut streams: Vec<Option<RawStream>> = Vec::with_capacity(rendered.len());
    for (raw_path, offset, frames) in &rendered {
        if *frames == 0 {
            streams.push(None);
            continue;
        }
        let file = File::open(raw_path).map_err(|e| ExportError::Io(e.to_string()))?;
        streams.push(Some(RawStream {
            reader: BufReader::new(file),
            start_frame: *offset,
            frames: *frames,
        }));
    }

    let tmp_wav = temps.track(sibling_temp_path(path, "tmp.wav"));
    let mut sink = WavSink::create(&tmp_wav, options.bit_depth, sample_rate)?;
    let chunk_frames = crate::engine::ENGINE_BLOCK_FRAMES;
    let mut mix_buf = vec![0.0f32; chunk_frames * STEREO_CHANNELS];
    let mut scratch: Vec<u8> = Vec::new();
    let mut position = 0u64;
    while position < total_frames {
        if cancel.load(Ordering::Relaxed) {
            return Err(ExportError::Cancelled);
        }
        let chunk_len = ((total_frames - position) as usize).min(chunk_frames);
        let chunk_end = position + chunk_len as u64;
        let mix = &mut mix_buf[..chunk_len * STEREO_CHANNELS];
        mix.fill(0.0);
        for stream in &mut streams {
            let Some(stream) = stream.as_mut() else {
                continue;
            };
            let src_start = stream.start_frame;
            let src_end = src_start.saturating_add(stream.frames);
            let inter_start = src_start.max(position);
            let inter_end = src_end.min(chunk_end);
            if inter_end <= inter_start {
                continue;
            }
            let read_frames = (inter_end - inter_start) as usize;
            scratch.resize(read_frames * STEREO_CHANNELS * 4, 0);
            stream
                .reader
                .read_exact(&mut scratch)
                .map_err(|e| ExportError::Io(e.to_string()))?;
            let dst_frame = (inter_start - position) as usize;
            for (i, bytes) in scratch.as_chunks::<8>().0.iter().enumerate() {
                let l = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                let r = f32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
                let at = (dst_frame + i) * STEREO_CHANNELS;
                mix[at] += l;
                mix[at + 1] += r;
            }
        }
        sink.write_block(mix)?;
        position = chunk_end;
        let fraction = position as f32 / total_frames as f32;
        on_progress(render_phase + fraction * (1.0 - render_phase));
    }
    sink.finalize()?;
    temps.disarm(&tmp_wav);
    if let Err(e) = std::fs::rename(&tmp_wav, path) {
        let _ = std::fs::remove_file(&tmp_wav);
        return Err(ExportError::Io(e.to_string()));
    }
    on_progress(1.0);
    Ok(())
}

/// 按来源边界渲染分轨 WAV（显式受控语义）。
///
/// 每份分轨经过该来源自身完整混音台（推子/声像/来源内发送与自动化），但
/// 不应用跨来源最终限幅；所有分轨等长并按对齐起点补静音，便于统一时间轴
/// 叠放。调用方应使用浮点位深（推荐 32-bit float）保留未限幅动态余量，
/// 原始浮点分轨相加后再做一次最终限幅等于整曲总混。输出文件不得已存在；
/// 所有临时文件写完才发布，失败/取消清理临时文件并移除本次已发布文件。
pub fn render_session_stems_to_wav(
    sources: &[OfflineAudioSource],
    paths: &[PathBuf],
    options: OfflineAudioRenderOptions,
    mut on_progress: impl FnMut(f32),
    cancel: Arc<AtomicBool>,
) -> Result<(), ExportError> {
    if sources.is_empty() {
        return Err(ExportError::Render("没有可导出的音频来源".into()));
    }
    if paths.len() != sources.len() {
        return Err(ExportError::Render(
            "分轨输出路径数量与来源数量不一致".into(),
        ));
    }
    let mut unique_paths = std::collections::HashSet::with_capacity(paths.len());
    for path in paths {
        if !unique_paths.insert(path.as_path()) {
            return Err(ExportError::Render("分轨输出路径重复".into()));
        }
        if path.exists() {
            return Err(ExportError::Io(format!(
                "分轨输出文件已存在: {}",
                path.display()
            )));
        }
    }
    let sample_rate = options.sample_rate;
    let mut temps = TempPaths::default();
    let source_count = sources.len();
    let render_phase = 0.75f32;
    let mut rendered: Vec<(PathBuf, u64, u64)> = Vec::with_capacity(source_count);
    for (idx, source) in sources.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(ExportError::Cancelled);
        }
        let raw_path = temps.track(sibling_temp_path(&paths[idx], &format!("source-{idx}.f32")));
        let base = idx as f32 / source_count as f32 * render_phase;
        let span = render_phase / source_count as f32;
        let (offset, frames) = {
            let progress = &mut on_progress;
            render_source_raw_file(
                source,
                &raw_path,
                sample_rate,
                |fraction| progress(base + fraction * span),
                &cancel,
            )?
        };
        rendered.push((raw_path, offset, frames));
    }
    let total_frames = rendered
        .iter()
        .filter(|(_, _, frames)| *frames > 0)
        .map(|(_, offset, frames)| offset.saturating_add(*frames))
        .max()
        .unwrap_or(0);
    if total_frames == 0 {
        return Err(ExportError::Render("歌曲时长为零，没有可导出的内容".into()));
    }

    let chunk_frames = crate::engine::ENGINE_BLOCK_FRAMES;
    let mut buf = vec![0.0f32; chunk_frames * STEREO_CHANNELS];
    let mut scratch: Vec<u8> = Vec::new();
    let mut pending_publish: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(source_count);
    for (idx, (raw_path, offset, frames)) in rendered.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(ExportError::Cancelled);
        }
        let tmp_wav = temps.track(sibling_temp_path(&paths[idx], "tmp.wav"));
        let mut sink = WavSink::create_unlimited(&tmp_wav, options.bit_depth, sample_rate)?;
        let mut stream = if *frames > 0 {
            Some(BufReader::new(
                File::open(raw_path).map_err(|e| ExportError::Io(e.to_string()))?,
            ))
        } else {
            None
        };
        let src_start = *offset;
        let src_end = src_start.saturating_add(*frames);
        let mut position = 0u64;
        while position < total_frames {
            if cancel.load(Ordering::Relaxed) {
                return Err(ExportError::Cancelled);
            }
            let n = ((total_frames - position) as usize).min(chunk_frames);
            let chunk_end = position + n as u64;
            let block = &mut buf[..n * STEREO_CHANNELS];
            block.fill(0.0);
            let inter_start = src_start.max(position);
            let inter_end = src_end.min(chunk_end);
            if inter_end > inter_start
                && let Some(reader) = stream.as_mut()
            {
                let read_frames = (inter_end - inter_start) as usize;
                scratch.resize(read_frames * STEREO_CHANNELS * 4, 0);
                reader
                    .read_exact(&mut scratch)
                    .map_err(|e| ExportError::Io(e.to_string()))?;
                let dst_frame = (inter_start - position) as usize;
                for (i, bytes) in scratch.as_chunks::<8>().0.iter().enumerate() {
                    let l = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                    let r = f32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
                    let at = (dst_frame + i) * STEREO_CHANNELS;
                    block[at] = l;
                    block[at + 1] = r;
                }
            }
            sink.write_block(block)?;
            position = chunk_end;
            let fraction =
                (idx as f32 + position as f32 / total_frames as f32) / source_count as f32;
            on_progress(render_phase + fraction * (1.0 - render_phase));
        }
        sink.finalize()?;
        pending_publish.push((tmp_wav, paths[idx].clone()));
    }

    let mut published: Vec<PathBuf> = Vec::with_capacity(pending_publish.len());
    for (tmp, target) in &pending_publish {
        temps.disarm(tmp);
        if let Err(e) = std::fs::rename(tmp, target) {
            let _ = std::fs::remove_file(tmp);
            for path in &published {
                let _ = std::fs::remove_file(path);
            }
            return Err(ExportError::Io(e.to_string()));
        }
        published.push(target.clone());
    }
    on_progress(1.0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use yinhe_core::NoteEvent;
    use yinhe_editor_core::document::Document;

    fn write_tone(dir: &Path, name: &str, value: f32, freq: Option<f32>) -> PathBuf {
        let wav = dir.join(format!("{name}.wav"));
        let sfz = dir.join(format!("{name}.sfz"));
        let sr = 48_000u32;
        let mut writer = hound::WavWriter::create(
            &wav,
            hound::WavSpec {
                channels: 1,
                sample_rate: sr,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for i in 0..4800 {
            let sample = match freq {
                Some(f) => (2.0 * std::f32::consts::PI * f * i as f32 / sr as f32).sin() * value,
                None => value,
            };
            writer
                .write_sample((sample * i16::MAX as f32) as i16)
                .unwrap();
        }
        writer.finalize().unwrap();
        std::fs::write(&sfz, format!("<region>\nsample={name}.wav key=60\n")).unwrap();
        sfz
    }

    fn one_note_source(sfz: &Path, channel: u8, origin: u32) -> OfflineAudioSource {
        let mut doc = Document::empty_new_project();
        let model = Arc::make_mut(&mut doc.data.model);
        {
            let track = Arc::make_mut(&mut model.tracks[1]);
            track.port = 0;
            track.channel = channel;
        }
        let track_count = model.tracks.len();
        let mut per_track = vec![Vec::new(); track_count];
        per_track[1].push(NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 480,
            key: 60,
            velocity: 100,
        });
        model.load_track_notes(per_track);
        model.refresh_tempo_map();
        let model = Arc::clone(&doc.data.model);
        let sf_configs =
            resolve_model_sf_configs(&model, &[], &[sfz.to_string_lossy().to_string()], None);
        OfflineAudioSource {
            model,
            mixer: doc.mixer.clone(),
            sf_configs,
            alignment_origin: origin,
        }
    }

    #[test]
    fn renders_non_silent_wav_and_atomic_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let sfz = write_tone(dir.path(), "tone", 0.5, Some(220.0));
        let source = one_note_source(&sfz, 0, 0);
        let out = dir.path().join("session.wav");
        let mut fractions = Vec::new();
        render_session_mix_to_wav(
            &[source],
            &out,
            OfflineAudioRenderOptions {
                sample_rate: 48_000,
                bit_depth: WavBitDepth::Bit16,
            },
            |p| fractions.push(p),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("离线渲染应成功");
        let mut reader = hound::WavReader::open(&out).unwrap();
        assert_eq!(reader.spec().channels, 2);
        assert_eq!(reader.spec().sample_rate, 48_000);
        assert_eq!(reader.spec().bits_per_sample, 16);
        let samples: Vec<i16> = reader.samples::<i16>().map(Result::unwrap).collect();
        assert!(samples.len() > 1_000, "应渲染完整音符长度及尾音");
        let peak = samples
            .iter()
            .map(|s| i32::from(*s).abs())
            .max()
            .unwrap_or(0);
        assert!(peak > 100, "WAV 应含实际合成内容，peak={peak}");
        assert!(
            fractions.windows(2).all(|w| w[1] + 1e-4 >= w[0]),
            "进度必须单调：{fractions:?}"
        );
        assert_eq!(fractions.last().copied(), Some(1.0));
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.contains(".tmp"), "不应残留临时 WAV: {name}");
            assert!(!name.contains(".source-"), "不应残留临时 PCM: {name}");
        }
    }

    #[test]
    fn cancel_removes_temp_and_never_publishes_output() {
        let dir = tempfile::tempdir().unwrap();
        let sfz = write_tone(dir.path(), "tone", 0.5, Some(220.0));
        let source = one_note_source(&sfz, 0, 0);
        let out = dir.path().join("cancelled.wav");
        let err = render_session_mix_to_wav(
            &[source],
            &out,
            OfflineAudioRenderOptions {
                sample_rate: 48_000,
                bit_depth: WavBitDepth::Bit16,
            },
            |_| {},
            Arc::new(AtomicBool::new(true)),
        )
        .unwrap_err();
        assert!(matches!(err, ExportError::Cancelled));
        assert!(!out.exists());
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.contains(".tmp"), "取消后不应残留临时 WAV: {name}");
            assert!(!name.contains(".source-"), "取消后不应残留临时 PCM: {name}");
        }
    }

    #[test]
    fn multi_source_mix_equals_sum_before_unified_limiter() {
        let dir = tempfile::tempdir().unwrap();
        let sfz_a = write_tone(dir.path(), "a", 0.15, None);
        let sfz_b = write_tone(dir.path(), "b", 0.25, None);
        let a = one_note_source(&sfz_a, 0, 0);
        let b = one_note_source(&sfz_b, 1, 0);
        let opts = OfflineAudioRenderOptions {
            sample_rate: 48_000,
            bit_depth: WavBitDepth::Bit32Float,
        };
        let out_a = dir.path().join("a.wav");
        let out_b = dir.path().join("b.wav");
        let out_ab = dir.path().join("ab.wav");
        render_session_mix_to_wav(
            std::slice::from_ref(&a),
            &out_a,
            opts,
            |_| {},
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        render_session_mix_to_wav(
            std::slice::from_ref(&b),
            &out_b,
            opts,
            |_| {},
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let mut fractions = Vec::new();
        render_session_mix_to_wav(
            &[a, b],
            &out_ab,
            opts,
            |p| fractions.push(p),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let read = |path: &Path| -> Vec<f32> {
            let mut reader = hound::WavReader::open(path).unwrap();
            reader.samples::<f32>().map(Result::unwrap).collect()
        };
        let a_samples = read(&out_a);
        let b_samples = read(&out_b);
        let ab_samples = read(&out_ab);
        assert!(ab_samples.len() > 1_000);
        let common = ab_samples.len().min(a_samples.len()).min(b_samples.len());
        for i in (0..common).step_by(4) {
            let expected = a_samples[i] + b_samples[i];
            assert!(
                (ab_samples[i] - expected).abs() < 1e-3,
                "第 {i} 样本应等于两来源相加：mixed={} expected={}",
                ab_samples[i],
                expected
            );
        }
        assert!(
            fractions.windows(2).all(|w| w[1] + 1e-4 >= w[0]),
            "多来源进度必须单调：{fractions:?}"
        );
        assert_eq!(fractions.last().copied(), Some(1.0));
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.contains(".tmp"), "不应残留临时 WAV: {name}");
            assert!(!name.contains(".source-"), "不应残留临时 PCM: {name}");
        }
    }

    #[test]
    fn source_alignment_origin_shifts_pcm_on_unified_bus() {
        let dir = tempfile::tempdir().unwrap();
        let sfz_a = write_tone(dir.path(), "a", 0.15, None);
        let sfz_b = write_tone(dir.path(), "b", 0.5, None);
        let a = one_note_source(&sfz_a, 0, 0);
        // 120 BPM / PPQ 480：480 tick = 0.5 秒 = 24000 采样。
        let b = one_note_source(&sfz_b, 1, 480);
        let out = dir.path().join("shifted.wav");
        render_session_mix_to_wav(
            &[a, b],
            &out,
            OfflineAudioRenderOptions {
                sample_rate: 48_000,
                bit_depth: WavBitDepth::Bit32Float,
            },
            |_| {},
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let mut reader = hound::WavReader::open(&out).unwrap();
        let samples: Vec<f32> = reader.samples::<f32>().map(Result::unwrap).collect();
        let left_at = |frame: usize| samples[frame * 2];
        let early = left_at(1_000);
        let shifted = left_at(25_000);
        assert!(
            early > 0.0 && shifted > early * 1.5,
            "偏移来源应在 24000 采样后才叠加：early={early} shifted={shifted}"
        );
        assert!(samples.len() / 2 > 30_000, "总长度应覆盖偏移后的尾音");
    }

    #[test]
    fn resolve_model_sf_configs_uses_overrides_and_builtin_fallback() {
        let mut doc = Document::empty_new_project();
        let model = Arc::make_mut(&mut doc.data.model);
        {
            let track = Arc::make_mut(&mut model.tracks[1]);
            track.port = 0;
            track.channel = 2;
        }
        let global = vec!["/global.sf2".to_string()];
        let overrides = vec![(2u8, vec!["/override.sfz".to_string()])];
        let configs = resolve_model_sf_configs(model, &overrides, &global, Some("/builtin.sf2"));
        assert_eq!(
            configs,
            vec![(2u8, vec!["/override.sfz".to_string()])],
            "工程覆盖优先"
        );
        let configs = resolve_model_sf_configs(model, &[(2, vec![])], &[], Some("/builtin.sf2"));
        assert_eq!(
            configs,
            vec![(2u8, vec!["/builtin.sf2".to_string()])],
            "空列表回退内置音色库"
        );
    }
}

#[cfg(test)]
mod stem_tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use yinhe_core::NoteEvent;
    use yinhe_editor_core::document::Document;

    fn write_tone(dir: &Path, name: &str, value: f32) -> PathBuf {
        let wav = dir.join(format!("{name}.wav"));
        let sfz = dir.join(format!("{name}.sfz"));
        let sr = 48_000u32;
        let mut writer = hound::WavWriter::create(
            &wav,
            hound::WavSpec {
                channels: 1,
                sample_rate: sr,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for _ in 0..4_800 {
            writer
                .write_sample((value * i16::MAX as f32) as i16)
                .unwrap();
        }
        writer.finalize().unwrap();
        std::fs::write(&sfz, format!("<region>\nsample={name}.wav key=60\n")).unwrap();
        sfz
    }

    fn one_note_source(sfz: &Path, channel: u8, origin: u32) -> OfflineAudioSource {
        let mut doc = Document::empty_new_project();
        let model = Arc::make_mut(&mut doc.data.model);
        {
            let track = Arc::make_mut(&mut model.tracks[1]);
            track.port = 0;
            track.channel = channel;
        }
        let track_count = model.tracks.len();
        let mut per_track = vec![Vec::new(); track_count];
        per_track[1].push(NoteEvent {
            id: 0,
            start_tick: 0,
            end_tick: 480,
            key: 60,
            velocity: 100,
        });
        model.load_track_notes(per_track);
        model.refresh_tempo_map();
        let model = Arc::clone(&doc.data.model);
        let sf_configs =
            resolve_model_sf_configs(&model, &[], &[sfz.to_string_lossy().to_string()], None);
        OfflineAudioSource {
            model,
            mixer: doc.mixer.clone(),
            sf_configs,
            alignment_origin: origin,
        }
    }

    fn read_f32(path: &Path) -> Vec<f32> {
        let mut reader = hound::WavReader::open(path).unwrap();
        reader.samples::<f32>().map(Result::unwrap).collect()
    }

    #[test]
    fn stems_pad_to_common_length_and_sum_to_prelimiter_mix() {
        let dir = tempfile::tempdir().unwrap();
        let sfz_a = write_tone(dir.path(), "a", 0.12);
        let sfz_b = write_tone(dir.path(), "b", 0.20);
        let a = one_note_source(&sfz_a, 0, 0);
        // 480 tick = 24000 采样（120BPM/480PPQ）。
        let b = one_note_source(&sfz_b, 1, 480);
        let opts = OfflineAudioRenderOptions {
            sample_rate: 48_000,
            bit_depth: WavBitDepth::Bit32Float,
        };
        let stem_a = dir.path().join("作品.stem001.wav");
        let stem_b = dir.path().join("作品.stem002.wav");
        let whole = dir.path().join("作品.wav");
        let mut fractions = Vec::new();
        render_session_stems_to_wav(
            &[a.clone(), b.clone()],
            &[stem_a.clone(), stem_b.clone()],
            opts,
            |p| fractions.push(p),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        render_session_mix_to_wav(
            &[a, b],
            &whole,
            opts,
            |_| {},
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let a_samples = read_f32(&stem_a);
        let b_samples = read_f32(&stem_b);
        let mix_samples = read_f32(&whole);
        assert_eq!(a_samples.len(), b_samples.len(), "所有分轨必须等长");
        let total_frames = a_samples.len() / 2;
        assert_eq!(total_frames, 48_000, "跨度应覆盖偏移 24000 + 主内容 24000");
        assert!(
            b_samples[..24_000 * 2].iter().all(|s| *s == 0.0),
            "带对齐偏移来源的首段应为静音"
        );
        assert!(
            b_samples[24_000 * 2..].iter().any(|s| s.abs() > 0.0),
            "偏移后来源分轨应含声音"
        );
        let peak = a_samples
            .iter()
            .chain(b_samples.iter())
            .fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak > 0.01, "分轨应含实际合成内容：peak={peak}");

        let latency = VolumeLimiter::new(48_000).latency_frames();
        assert_eq!(mix_samples.len() / 2, total_frames + latency);
        for frame in 0..total_frames {
            for ch in 0..2 {
                let mixed = mix_samples[(frame + latency) * 2 + ch];
                let sum = a_samples[frame * 2 + ch] + b_samples[frame * 2 + ch];
                assert!(
                    (mixed - sum).abs() < 1e-4,
                    "第 {frame} 帧通道 {ch}：总混应按最终限幅前的浮点分轨相加（mixed={mixed}, sum={sum}）"
                );
            }
        }
        assert!(fractions.windows(2).all(|w| w[1] + 1e-4 >= w[0]));
        assert_eq!(fractions.last().copied(), Some(1.0));
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.contains(".tmp"), "不应残留临时 WAV: {name}");
            assert!(!name.contains(".source-"), "不应残留临时 PCM: {name}");
        }
    }

    #[test]
    fn stems_cancel_reject_bad_paths_and_cleanup_temps() {
        let dir = tempfile::tempdir().unwrap();
        let sfz = write_tone(dir.path(), "a", 0.2);
        let a = one_note_source(&sfz, 0, 0);
        let opts = OfflineAudioRenderOptions {
            sample_rate: 48_000,
            bit_depth: WavBitDepth::Bit32Float,
        };
        let out = dir.path().join("stem.wav");
        let err = render_session_stems_to_wav(
            std::slice::from_ref(&a),
            std::slice::from_ref(&out),
            opts,
            |_| {},
            Arc::new(AtomicBool::new(true)),
        )
        .unwrap_err();
        assert!(matches!(err, ExportError::Cancelled));
        assert!(!out.exists());

        let err = render_session_stems_to_wav(
            std::slice::from_ref(&a),
            &[],
            opts,
            |_| {},
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap_err();
        assert!(matches!(err, ExportError::Render(_)));

        let dup = [out.clone(), out.clone()];
        let err = render_session_stems_to_wav(
            &[a.clone(), a.clone()],
            &dup,
            opts,
            |_| {},
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap_err();
        assert!(matches!(err, ExportError::Render(_)));

        std::fs::write(&out, b"existing").unwrap();
        let err = render_session_stems_to_wav(
            std::slice::from_ref(&a),
            std::slice::from_ref(&out),
            opts,
            |_| {},
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap_err();
        assert!(matches!(err, ExportError::Io(_)));
        assert_eq!(std::fs::read(&out).unwrap(), b"existing");
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.contains(".tmp"), "失败后不应残留临时 WAV: {name}");
            assert!(!name.contains(".source-"), "失败后不应残留临时 PCM: {name}");
        }
    }
}
