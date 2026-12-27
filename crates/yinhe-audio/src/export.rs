use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use yinhe_dsp::dsp::limiter::VolumeLimiter;

use crate::engine::AudioEngine;

/// Shared export progress state, updated from the background thread.
#[derive(Clone)]
pub struct ExportProgress {
    pub visible: bool,
    pub progress: f32,
    pub status: String,
    pub total_duration_secs: f64,
    pub rendered_secs: f64,
    pub started_at: Option<Instant>,
    pub voice_count: u64,
    /// 导出期间出现过的最大活跃声部数。
    pub peak_voice_count: u64,
    /// 分阶段累计耗时：合成/混音渲染、限幅、WAV 写出。
    pub render_ns: u64,
    pub limiter_ns: u64,
    pub write_ns: u64,
    /// Real-time speed of the most recent render chunk.
    pub render_speed: f64,
    /// Overall average speed since rendering started.
    pub overall_speed: f64,
    /// 导出已结束（成功/失败/中止）：UI 轮询此标志收尾。
    pub finished: bool,
    /// 失败原因（None = 无错误；中止时为 "已中止"）。
    pub error: Option<String>,
    /// 失败是否由真实的磁盘空间不足写盘错误导致。
    pub error_storage_full: bool,
    /// 最终输出安全防线静音的块数（引擎限幅前 + 导出限幅后）。
    pub output_muted_blocks: u64,
    /// 触发静音的非有限样本数。
    pub output_non_finite_samples: u64,
    /// 触发静音的溢出级异常幅值样本数。
    pub output_abnormal_samples: u64,
}

impl ExportProgress {
    pub fn new() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            visible: false,
            progress: 0.0,
            status: String::new(),
            total_duration_secs: 0.0,
            rendered_secs: 0.0,
            started_at: None,
            voice_count: 0,
            peak_voice_count: 0,
            render_ns: 0,
            limiter_ns: 0,
            write_ns: 0,
            render_speed: 0.0,
            overall_speed: 0.0,
            finished: false,
            error: None,
            error_storage_full: false,
            output_muted_blocks: 0,
            output_non_finite_samples: 0,
            output_abnormal_samples: 0,
        }))
    }

    pub fn reset(&mut self) {
        self.visible = true;
        self.progress = 0.0;
        self.status = "准备中…".into();
        self.total_duration_secs = 0.0;
        self.rendered_secs = 0.0;
        self.started_at = Some(Instant::now());
        self.voice_count = 0;
        self.peak_voice_count = 0;
        self.render_ns = 0;
        self.limiter_ns = 0;
        self.write_ns = 0;
        self.render_speed = 0.0;
        self.overall_speed = 0.0;
        self.finished = false;
        self.error = None;
        self.error_storage_full = false;
        self.output_muted_blocks = 0;
        self.output_non_finite_samples = 0;
        self.output_abnormal_samples = 0;
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WavBitDepth {
    Bit16,
    Bit24,
    Bit32Float,
}

#[derive(Debug)]
pub enum ExportError {
    Io { msg: String, storage_full: bool },
    Render(String),
    Cancelled,
}

impl ExportError {
    /// 写盘失败是否由磁盘空间不足导致。
    pub fn is_storage_full(&self) -> bool {
        matches!(
            self,
            ExportError::Io {
                storage_full: true,
                ..
            }
        )
    }
}

impl std::fmt::Display for ExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExportError::Io { msg, .. } => write!(f, "IO error: {}", msg),
            ExportError::Render(msg) => write!(f, "Render error: {}", msg),
            ExportError::Cancelled => write!(f, "Export cancelled"),
        }
    }
}

impl From<hound::Error> for ExportError {
    fn from(e: hound::Error) -> Self {
        let storage_full = match &e {
            hound::Error::IoError(err) => yinhe_core::io_util::is_storage_full_error(err),
            _ => false,
        };
        ExportError::Io {
            msg: e.to_string(),
            storage_full,
        }
    }
}

const STEREO_CHANNELS: usize = 2;
/// Safety limit: stop rendering tails after this many seconds even if voices
/// are still active (prevents infinite loop on stuck voices).
const MAX_TAIL_SECONDS: f64 = 30.0;

// ── 渲染线程导出任务 ──

/// 渲染线程的导出任务：逐块离线渲染实时引擎（含全部 insert/乐器插件与
/// PDC 延迟补偿）并写 WAV。
///
/// 与实时播放共用同一个 [`AudioEngine`]：插件实例始终在原本的线程上，
/// 无需重新加载/重建，导出结果与实时听感一致（含混音台与插件链）。
pub(crate) struct ExportJob {
    writer: hound::WavWriter<std::io::BufWriter<std::fs::File>>,
    bit_depth: WavBitDepth,
    limiter: VolumeLimiter,
    buf: Vec<f32>,
    sample_rate: u32,
    /// 主内容时长（采样）。
    main_duration: u64,
    /// 主内容已渲染（采样）。
    rendered: u64,
    /// 尾音已渲染（采样）。
    tail_rendered: u64,
    /// 尾音上限（采样；防 voice 卡死导致无限循环）。
    max_tail_samples: u64,
    /// 是否已进入尾音阶段。
    in_tail: bool,
    progress: Arc<Mutex<ExportProgress>>,
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    prev_instant: Instant,
    prev_rendered_secs: f64,
    render_ns: u64,
    limiter_ns: u64,
    write_ns: u64,
    /// 限幅后最终出口防线累计（引擎限幅前的累计从 engine 读取后合并）。
    output_safety: crate::output_guard::OutputSafetyStats,
    /// 本次导出开始时引擎累计的基线（进度只报本次导出增量）。
    engine_output_base: Option<crate::output_guard::OutputSafetyStats>,
}

impl ExportJob {
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub(crate) fn new(
        path: &Path,
        bit_depth: WavBitDepth,
        sample_rate: u32,
        main_duration: u64,
        chunk_frames: usize,
        progress: Arc<Mutex<ExportProgress>>,
        cancel: Arc<AtomicBool>,
        pause: Arc<AtomicBool>,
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
        if let Ok(mut p) = progress.lock() {
            p.reset();
            p.total_duration_secs = main_duration as f64 / sample_rate as f64;
        }
        Ok(Self {
            writer,
            bit_depth,
            limiter: VolumeLimiter::new(sample_rate),
            buf: vec![0.0; chunk_frames * STEREO_CHANNELS],
            sample_rate,
            main_duration,
            rendered: 0,
            tail_rendered: 0,
            max_tail_samples: (MAX_TAIL_SECONDS * sample_rate as f64) as u64,
            in_tail: false,
            progress,
            cancel,
            pause,
            prev_instant: Instant::now(),
            prev_rendered_secs: 0.0,
            render_ns: 0,
            limiter_ns: 0,
            write_ns: 0,
            output_safety: crate::output_guard::OutputSafetyStats::default(),
            engine_output_base: None,
        })
    }

    /// 是否被用户暂停（渲染线程跳过本块，保持命令处理）。
    pub(crate) fn paused(&self) -> bool {
        self.pause.load(Ordering::Relaxed)
    }

    /// 是否被用户取消。
    pub(crate) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// 渲染下一块并写盘；返回 false = 导出内容已全部完成。
    pub(crate) fn step(&mut self, engine: &mut AudioEngine) -> Result<bool, ExportError> {
        // 首次进入导出前锁定引擎累计基线，本次导出只上报自身增量。
        self.engine_output_base
            .get_or_insert_with(|| engine.output_safety());
        let chunk = self.buf.len() / STEREO_CHANNELS;
        if !self.in_tail {
            if self.rendered >= self.main_duration {
                self.in_tail = true;
            } else {
                let n = ((self.main_duration - self.rendered) as usize).min(chunk);
                self.render_block(engine, n)?;
                self.rendered += n as u64;
                self.report_progress(engine);
                return Ok(true);
            }
        }
        // 尾音阶段：让 release 尾音自然衰减。
        if self.tail_rendered >= self.max_tail_samples {
            return Ok(false);
        }
        // 主内容刚结束：先探测是否还有尾音（voice/插件），已静音则立即收尾，
        // 不写多余的静音块。
        if self.tail_rendered == 0 && engine.voice_count() == 0 && !engine.has_active_plugins() {
            return Ok(false);
        }
        let remaining = (self.max_tail_samples - self.tail_rendered) as usize;
        let n = remaining.min(chunk);
        self.render_block(engine, n)?;
        self.tail_rendered += n as u64;
        self.report_progress(engine);
        // xsynth voice 与插件都静了才算尾音结束。插件（insert/乐器）的尾音
        // 无法逐块探测，有插件时按上限渲染满。
        Ok(engine.voice_count() != 0 || engine.has_active_plugins())
    }

    fn render_block(&mut self, engine: &mut AudioEngine, n: usize) -> Result<(), ExportError> {
        let buf = &mut self.buf[..n * STEREO_CHANNELS];
        #[cfg(feature = "tracy")]
        let _render_span = tracy_client::span!("Export::RenderBlock");
        let t_render = Instant::now();
        engine.render(buf);
        self.render_ns = self
            .render_ns
            .saturating_add(t_render.elapsed().as_nanos() as u64);
        #[cfg(feature = "tracy")]
        drop(_render_span);
        // 与实时输出一致：无条件前瞻限幅（32-bit float 同样限幅，避免"同一工程
        // 不同导出格式听感不同"；32f 的原始幅度可由用户自行关限幅后导出）。
        #[cfg(feature = "tracy")]
        let _limit_span = tracy_client::span!("Export::LimitBlock");
        let t_limit = Instant::now();
        self.limiter.limit(buf);
        self.limiter_ns = self
            .limiter_ns
            .saturating_add(t_limit.elapsed().as_nanos() as u64);
        #[cfg(feature = "tracy")]
        drop(_limit_span);
        #[cfg(feature = "tracy")]
        let _write_span = tracy_client::span!("Export::WriteBlock");
        // 最终出口防线（限幅之后）：正常路径引擎写 master 时已挡住坏块并
        // 整块静音，这里再兜底限幅器自身可能产生的非有限/溢出样本，确保
        // 32f 原始 WAV 也不会写出 NaN/Inf。坏块整块清零并重置限幅器状态。
        let fault = crate::output_guard::guard_output_block(buf);
        if !fault.is_clean() {
            self.output_safety.record(fault);
            self.limiter.reset();
        }
        let t_write = Instant::now();
        write_samples(&mut self.writer, buf, self.bit_depth)?;
        self.write_ns = self
            .write_ns
            .saturating_add(t_write.elapsed().as_nanos() as u64);
        Ok(())
    }

    fn report_progress(&mut self, engine: &AudioEngine) {
        let progress = Arc::clone(&self.progress);
        let Ok(mut p) = progress.lock() else {
            return;
        };
        p.rendered_secs = (self.rendered + self.tail_rendered) as f64 / self.sample_rate as f64;
        p.voice_count = engine.voice_count();
        p.peak_voice_count = p.peak_voice_count.max(p.voice_count);
        p.render_ns = self.render_ns;
        p.limiter_ns = self.limiter_ns;
        p.write_ns = self.write_ns;
        let engine_now = engine.output_safety();
        let base = *self.engine_output_base.get_or_insert(engine_now);
        let mut safety = engine_now.since(base);
        safety.merge(self.output_safety);
        p.output_muted_blocks = safety.muted_blocks;
        p.output_non_finite_samples = safety.non_finite_samples;
        p.output_abnormal_samples = safety.abnormal_samples;
        let now = Instant::now();
        let dt_wall = self.prev_instant.elapsed().as_secs_f64();
        let dt_rendered = p.rendered_secs - self.prev_rendered_secs;
        if dt_wall > 0.0 {
            p.render_speed = dt_rendered / dt_wall;
        }
        if let Some(start) = p.started_at {
            let elapsed = start.elapsed().as_secs_f64();
            if elapsed > 0.0 {
                p.overall_speed = p.rendered_secs / elapsed;
            }
        }
        let frac = if self.in_tail {
            let tail_pct = self.tail_rendered as f32 / self.max_tail_samples.max(1) as f32;
            0.90 + tail_pct * 0.09
        } else {
            0.05 + (self.rendered as f32 / self.main_duration.max(1) as f32) * 0.85
        };
        p.progress = frac.min(0.99);
        p.status = if self.in_tail {
            "余韵衰减中".to_string()
        } else {
            format!("渲染中 {:.0}%", frac * 100.0)
        };
        self.prev_rendered_secs = p.rendered_secs;
        self.prev_instant = now;
    }

    /// 收尾写盘（成功路径；取消路径不调用，保留不完整文件）。
    pub(crate) fn finalize(mut self) -> Result<(), ExportError> {
        // 补上限幅器延迟线残留（末段 lookahead，约 3ms），否则尾部缺一小段。
        {
            let latency = self.limiter.latency_frames();
            let mut buf = vec![0.0f32; latency * STEREO_CHANNELS];
            let frames = self.limiter.flush(&mut buf);
            if frames > 0 {
                let slice = &mut buf[..frames * STEREO_CHANNELS];
                let fault = crate::output_guard::guard_output_block(slice);
                if !fault.is_clean() {
                    self.output_safety.record(fault);
                }
                write_samples(&mut self.writer, slice, self.bit_depth)?;
            }
        }
        self.writer.finalize().map_err(ExportError::from)
    }

    /// 进度共享句柄（收尾时写完成状态）。
    pub(crate) fn progress_handle(&self) -> Arc<Mutex<ExportProgress>> {
        Arc::clone(&self.progress)
    }
}

/// 按位深写样本（导出写盘共用）。
pub(crate) fn write_samples(
    writer: &mut hound::WavWriter<std::io::BufWriter<std::fs::File>>,
    buf: &[f32],
    bit_depth: WavBitDepth,
) -> Result<(), hound::Error> {
    match bit_depth {
        WavBitDepth::Bit16 => {
            for &s in buf.iter() {
                let clamped = s.clamp(-1.0, 1.0);
                writer.write_sample((clamped * i16::MAX as f32) as i16)?;
            }
        }
        WavBitDepth::Bit24 => {
            for &s in buf.iter() {
                let clamped = s.clamp(-1.0, 1.0);
                let val = (clamped * 8_388_607.0) as i32;
                writer.write_sample(val)?;
            }
        }
        WavBitDepth::Bit32Float => {
            for &s in buf.iter() {
                writer.write_sample(s)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod job_tests {
    use super::*;
    use crate::channel_layout::ChannelLayout;
    use crate::engine::AudioEngine;
    use yinhe_core::{ConductorData, NoteEvent, ProjectMeta, TrackData, YinModel};
    use yinhe_types::{AutomationEvent, AutomationLane, AutomationTarget, SegmentShape};

    /// 1 拍、单个音符的模型（120 BPM / PPQ 480）。
    fn tiny_model() -> Arc<YinModel> {
        let conductor = ConductorData {
            tempo: AutomationLane {
                target: AutomationTarget::Tempo,
                track: 0,
                events: vec![AutomationEvent {
                    id: 0,
                    tick: 0,
                    value: 120.0,
                    shape: SegmentShape::Step,
                }],
            },
            time_sig: Vec::new(),
            key_sig: Vec::new(),
            markers: Vec::new(),
            lyrics: Vec::new(),
            chord: Vec::new(),
        };
        let mut model = YinModel {
            conductor: Arc::new(conductor),
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            meta: ProjectMeta {
                ppq: 480,
                ..ProjectMeta::default()
            },
            ..Default::default()
        };
        model.load_track_notes(vec![vec![NoteEvent {
            start_tick: 0,
            end_tick: 480,
            key: 60,
            velocity: 100,
            id: 0,
        }]]);
        model.rebuild();
        Arc::new(model)
    }

    /// 导出任务应写出与主内容等长的 WAV（无插件、无 voice 时尾音立即结束）。
    #[test]
    fn export_job_writes_main_duration() {
        let model = tiny_model();
        let layout = ChannelLayout::from_model(&model);
        let mut engine = AudioEngine::new(48000, layout);
        engine.handle_command(crate::spawn::AudioCommand::LoadModel { model });
        let main_duration = engine.duration_samples();
        assert!(
            main_duration >= 24000,
            "1 拍 @120BPM/48kHz = 24000 采样，实际 {main_duration}"
        );
        engine.handle_command(crate::spawn::AudioCommand::Play { from_sample: 0 });

        let dir = std::env::temp_dir().join("yinhe_export_job_test");
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        let path = dir.join("export_job_test.wav");
        let progress = ExportProgress::new();
        let cancel = Arc::new(AtomicBool::new(false));
        let pause = Arc::new(AtomicBool::new(false));
        let mut job = ExportJob::new(
            &path,
            WavBitDepth::Bit16,
            48000,
            main_duration,
            512,
            Arc::clone(&progress),
            cancel,
            pause,
        )
        .expect("创建导出任务");

        let mut steps = 0u32;
        while job.step(&mut engine).expect("导出渲染") {
            steps += 1;
            assert!(steps < 100_000, "导出未收敛（死循环）");
        }
        job.finalize().expect("写盘收尾");

        let reader = hound::WavReader::open(&path).expect("读回 WAV");
        let spec = reader.spec();
        assert_eq!(spec.sample_rate, 48000);
        assert_eq!(spec.channels, 2);
        assert_eq!(spec.bits_per_sample, 16);
        let frames = reader.len() as u64 / spec.channels as u64;
        // finalize 会补齐前瞻限幅器的延迟线残留（约 3ms @48k）：WAV 总帧数
        // = 主内容 + 前瞻帧数（实时输出同样有该延迟，不丢音频）。
        let latency = VolumeLimiter::new(48_000).latency_frames() as u64;
        assert_eq!(
            frames,
            main_duration + latency,
            "帧数应等于主内容长度 + 限幅器前瞻"
        );

        if let Ok(p) = progress.lock() {
            let expect = main_duration as f64 / 48000.0;
            assert!((p.total_duration_secs - expect).abs() < 1e-9);
        }
        let _ = std::fs::remove_file(&path);
    }

    /// 最终输出安全防线端到端：Master insert 每块注入 NaN，导出的 32f WAV
    /// 必须全部有限且为静音，进度上报触发静音次数与非有限样本数。
    #[test]
    fn export_mutes_non_finite_output_and_reports_diagnostics() {
        struct NanInsert;
        impl yinhe_mixer::InsertProcessor for NanInsert {
            fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
                if let Some(v) = left.first_mut() {
                    *v = f32::NAN;
                }
                if let Some(v) = right.first_mut() {
                    *v = f32::NAN;
                }
            }
            fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
                self
            }
        }

        let layout = ChannelLayout::from_mask(vec![true]);
        let mut engine = AudioEngine::new(48_000, layout);
        engine.insert_add(yinhe_types::ChannelId::Master, 0, Box::new(NanInsert));
        engine.playback.playing = true;

        let dir = std::env::temp_dir().join("yinhe_export_guard_test");
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        let path = dir.join("export_guard_test.wav");
        let progress = ExportProgress::new();
        let cancel = Arc::new(AtomicBool::new(false));
        let pause = Arc::new(AtomicBool::new(false));
        let mut job = ExportJob::new(
            &path,
            WavBitDepth::Bit32Float,
            48_000,
            1_024,
            512,
            Arc::clone(&progress),
            cancel,
            pause,
        )
        .expect("创建导出任务");
        job.max_tail_samples = 0;
        let mut steps = 0u32;
        while job.step(&mut engine).expect("导出渲染") {
            steps += 1;
            assert!(steps < 100, "主内容仅 2 块，不得死循环");
        }
        job.finalize().expect("写盘收尾");

        let mut reader = hound::WavReader::open(&path).expect("读回 WAV");
        let samples: Vec<f32> = reader
            .samples::<f32>()
            .map(|s| s.expect("读取样本"))
            .collect();
        assert!(!samples.is_empty());
        assert!(
            samples.iter().all(|s| s.is_finite()),
            "导出 WAV 不得包含 NaN/Inf"
        );
        assert!(
            samples.iter().all(|&s| s == 0.0),
            "注入 NaN 的块必须整块静音，不能 clamp 成非零样本"
        );
        let p = progress.lock().expect("progress");
        assert_eq!(p.output_muted_blocks, 2, "两个主内容块都应被静音并计数");
        assert_eq!(p.output_non_finite_samples, 4);
        assert_eq!(p.output_abnormal_samples, 0);
        let _ = std::fs::remove_file(&path);
    }

    /// 0 BPM 剪切：导出时长按剪切后的时间轴计算（跳过 480..960）。
    #[test]
    fn duration_skips_zero_bpm_cut() {
        let conductor = ConductorData {
            tempo: AutomationLane {
                target: AutomationTarget::Tempo,
                track: 0,
                events: vec![
                    AutomationEvent {
                        id: 0,
                        tick: 0,
                        value: 120.0,
                        shape: SegmentShape::Step,
                    },
                    AutomationEvent {
                        id: 0,
                        tick: 480,
                        value: 0.0,
                        shape: SegmentShape::Step,
                    },
                    AutomationEvent {
                        id: 0,
                        tick: 960,
                        value: 60.0,
                        shape: SegmentShape::Step,
                    },
                ],
            },
            time_sig: Vec::new(),
            key_sig: Vec::new(),
            markers: Vec::new(),
            lyrics: Vec::new(),
            chord: Vec::new(),
        };
        let mut model = YinModel {
            conductor: Arc::new(conductor),
            tracks: vec![Arc::new(TrackData::new(0, 0))],
            meta: ProjectMeta {
                ppq: 480,
                ..ProjectMeta::default()
            },
            ..Default::default()
        };
        model.load_track_notes(vec![vec![NoteEvent {
            start_tick: 0,
            end_tick: 1920,
            key: 60,
            velocity: 100,
            id: 0,
        }]]);
        model.rebuild();
        let model = Arc::new(model);

        let layout = ChannelLayout::from_model(&model);
        let mut engine = AudioEngine::new(48000, layout);
        engine.handle_command(crate::spawn::AudioCommand::LoadModel { model });
        // 0..480 @120 = 0.5s；剪切 480..960；960..1920 @60 = 2s；共 2.5s。
        assert_eq!(engine.duration_samples(), 120_000);
    }

    /// 取消后不再推进（step 上层会看到 cancelled 标志）。
    #[test]
    fn export_job_reports_cancel_flag() {
        let model = tiny_model();
        let layout = ChannelLayout::from_model(&model);
        let mut engine = AudioEngine::new(48000, layout);
        engine.handle_command(crate::spawn::AudioCommand::LoadModel { model });
        let main_duration = engine.duration_samples();
        let progress = ExportProgress::new();
        let cancel = Arc::new(AtomicBool::new(false));
        let pause = Arc::new(AtomicBool::new(true));
        let job = ExportJob::new(
            &std::env::temp_dir().join("yinhe_export_job_cancel.wav"),
            WavBitDepth::Bit16,
            48000,
            main_duration,
            512,
            progress,
            Arc::clone(&cancel),
            pause,
        )
        .expect("创建导出任务");
        assert!(!job.cancelled());
        assert!(job.paused());
        cancel.store(true, Ordering::Relaxed);
        assert!(job.cancelled());
    }
}

/// Write RIFF `LIST/INFO` metadata chunks into an existing WAV file.
///
/// WAV has no standard cover-art chunk; cover art is intentionally skipped here
/// (FLAC/MP3 will carry it). Empty fields are omitted.
///
/// `encoding` 决定标签文本的字节编码。RIFF 规定 INFO 文本用「系统代码页」，
/// Windows 资源管理器按 ANSI 读：UTF-8 的中文标签在中文 Windows 上会显示成乱码
/// （含全角标点或 U+FFFD 时正好是「锟斤拷」），所以中文环境要传 GBK。
/// 目标编码里表示不了的字符会被 `encoding_rs` 写成 `&#NNNN;`。
pub fn write_wav_info_tags(
    path: &Path,
    info: &yinhe_core::SongInfo,
    encoding: yinhe_midi::MidiImportEncoding,
) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom, Write};

    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("打开 WAV 失败: {e}"))?;
    let mut header = [0u8; 12];
    file.read_exact(&mut header)
        .map_err(|e| format!("读取 WAV 头失败: {e}"))?;
    if &header[0..4] != b"RIFF" || &header[8..12] != b"WAVE" {
        return Err("不是 RIFF/WAVE 文件".into());
    }

    let mut subs: Vec<u8> = Vec::new();
    let mut push = |id: &[u8; 4], text: &str| {
        if text.is_empty() {
            return;
        }
        let bytes = encoding.encode(text);
        subs.extend_from_slice(id);
        subs.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        subs.extend_from_slice(&bytes);
        if bytes.len() % 2 == 1 {
            subs.push(0);
        }
    };
    push(b"INAM", &info.name);
    push(b"IART", &info.effective_artist());
    push(b"IPRD", &info.album);
    push(b"ICRD", &info.year);
    push(b"IGNR", &info.genre);
    let mut comment = info.description.clone();
    if let Some(primary) = info.artists.first() {
        if !primary.bio.trim().is_empty() {
            if !comment.is_empty() {
                comment.push('\n');
            }
            comment.push_str(primary.bio.trim());
        }
        for site in &primary.websites {
            if !site.trim().is_empty() {
                if !comment.is_empty() {
                    comment.push('\n');
                }
                comment.push_str(site.trim());
            }
        }
    }
    push(b"ICMT", &comment);
    push(b"ICOP", &info.copyright);
    if info.track_no > 0 {
        push(b"ITRK", &info.track_no.to_string());
    }
    if info.disc_no > 0 {
        push(b"IPRT", &info.disc_no.to_string());
    }
    if subs.is_empty() {
        return Ok(());
    }

    let old_len = file
        .metadata()
        .map_err(|e| format!("读取 WAV 大小失败: {e}"))?
        .len();
    file.seek(SeekFrom::End(0))
        .map_err(|e| format!("定位 WAV 末尾失败: {e}"))?;
    let list_size = 4 + subs.len() as u32;
    file.write_all(b"LIST")
        .and_then(|_| file.write_all(&list_size.to_le_bytes()))
        .and_then(|_| file.write_all(b"INFO"))
        .and_then(|_| file.write_all(&subs))
        .map_err(|e| format!("写入 INFO 失败: {e}"))?;
    let mut new_len = old_len + 8 + u64::from(list_size);
    if new_len % 2 == 1 {
        file.write_all(&[0])
            .map_err(|e| format!("写入 RIFF pad 失败: {e}"))?;
        new_len += 1;
    }
    let riff_size = u32::try_from(new_len.saturating_sub(8))
        .map_err(|_| "WAV 超过 4GB，无法写入 RIFF 长度".to_string())?;
    file.seek(SeekFrom::Start(4))
        .and_then(|_| file.write_all(&riff_size.to_le_bytes()))
        .map_err(|e| format!("更新 RIFF 长度失败: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tag_tests {
    use super::*;

    #[test]
    fn wav_info_tags_append_and_keep_readable() {
        let dir = std::env::temp_dir().join(format!(
            "yinhe-wav-tags-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.wav");
        {
            let spec = hound::WavSpec {
                channels: 2,
                sample_rate: 48_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut w = hound::WavWriter::create(&path, spec).unwrap();
            for _ in 0..16 {
                w.write_sample(0i16).unwrap();
                w.write_sample(0i16).unwrap();
            }
            w.finalize().unwrap();
        }
        let info = yinhe_core::SongInfo {
            name: "Song".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            track_no: 3,
            ..Default::default()
        };
        write_wav_info_tags(&path, &info, yinhe_midi::MidiImportEncoding::Utf8).expect("tags");
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.windows(4).any(|w| w == b"LIST"));
        assert!(bytes.windows(4).any(|w| w == b"INAM"));
        assert!(bytes.windows(4).any(|w| w == b"Song"));
        let reader = hound::WavReader::open(&path).expect("仍可读回 WAV");
        assert_eq!(reader.len(), 32);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 标签文本按传入编码写：GBK 的中文标签在中文 Windows 上能被资源管理器正确读出，
    /// UTF-8 则是 macOS / Linux 播放器的预期。
    #[test]
    fn wav_info_tags_use_selected_encoding() {
        let dir = std::env::temp_dir().join(format!(
            "yinhe-wav-tags-enc-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let make_wav = |name: &str| {
            let path = dir.join(name);
            let spec = hound::WavSpec {
                channels: 2,
                sample_rate: 48_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut w = hound::WavWriter::create(&path, spec).unwrap();
            for _ in 0..16 {
                w.write_sample(0i16).unwrap();
                w.write_sample(0i16).unwrap();
            }
            w.finalize().unwrap();
            path
        };
        let info = yinhe_core::SongInfo {
            name: "中文歌曲".into(),
            ..Default::default()
        };
        let utf8 = "中文歌曲".as_bytes();
        let gbk = yinhe_midi::MidiImportEncoding::Gbk.encode("中文歌曲");
        assert_ne!(utf8, gbk.as_slice(), "GBK 与 UTF-8 字节应不同");

        let gbk_path = make_wav("gbk.wav");
        write_wav_info_tags(&gbk_path, &info, yinhe_midi::MidiImportEncoding::Gbk).expect("gbk");
        let bytes = std::fs::read(&gbk_path).unwrap();
        assert!(bytes.windows(gbk.len()).any(|w| w == gbk.as_slice()));
        assert!(!bytes.windows(utf8.len()).any(|w| w == utf8));

        let utf8_path = make_wav("utf8.wav");
        write_wav_info_tags(&utf8_path, &info, yinhe_midi::MidiImportEncoding::Utf8).expect("utf8");
        let bytes = std::fs::read(&utf8_path).unwrap();
        assert!(bytes.windows(utf8.len()).any(|w| w == utf8));
        assert_eq!(
            hound::WavReader::open(&utf8_path)
                .expect("仍可读回 WAV")
                .len(),
            32
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
