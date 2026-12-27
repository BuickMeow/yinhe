//! Yinhe 导出性能基准入口（release 单进程单场景，`cargo xtask bench <name>` 调用）。
//!
//! 每个子命令在独立进程中构造/加载样本，仅对目标导出链路计时，输出单行 JSON：
//! `wall_ms`、`cpu_ms`（进程累计）、`peak_rss_mb`（进程峰值）、`rss_before_mb`、
//! `output_bytes`、`temp_peak_bytes`（导出目录隐藏临时文件采样峰值）、`correctness`。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use yinhe_core::{NoteEvent, ProjectMeta, TrackData, YinModel};

mod edit;
mod perf_io;

const DEFAULT_NOTES: u64 = 500_000;

struct Args {
    values: BTreeMap<String, String>,
    flags: Vec<String>,
    positionals: Vec<String>,
}

impl Args {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut values = BTreeMap::new();
        let mut flags = Vec::new();
        let mut positionals = Vec::new();
        let mut it = args.iter();
        while let Some(arg) = it.next() {
            if let Some(rest) = arg.strip_prefix("--") {
                if let Some((k, v)) = rest.split_once('=') {
                    values.insert(k.to_string(), v.to_string());
                } else if matches!(
                    rest,
                    "help" | "verify" | "dedup" | "keep-temp" | "breakdown" | "no-history"
                ) {
                    flags.push(rest.to_string());
                } else {
                    let v = it.next().ok_or_else(|| format!("参数 --{rest} 缺少值"))?;
                    values.insert(rest.to_string(), v.clone());
                }
            } else {
                positionals.push(arg.clone());
            }
        }
        Ok(Self {
            values,
            flags,
            positionals,
        })
    }

    fn value(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    fn u64(&self, key: &str, default: u64) -> Result<u64, String> {
        match self.value(key) {
            Some(v) => v
                .parse()
                .map_err(|_| format!("参数 --{key} 不是合法整数: {v}")),
            None => Ok(default),
        }
    }

    fn flag(&self, key: &str) -> bool {
        self.flags.iter().any(|f| f == key)
    }
}

fn usage() -> &'static str {
    "用法: yinhe-bench <midi-load|midi-export|midi-merge|archive-export|flp-export|project-save|audio-load|audio-render|edit|quick|baseline|compare|report> [选项]\n\
     通用: --input <midi> --notes <N> --tracks <T> --cc <每轨CC数> --lyrics <每轨歌词数>\n\
     midi-merge: --projects <P> --notes <总音符数>\n\
     archive-export: --format 7z|zip\n\
     flp-export: --format flp|zip\n\
     project-save: --notes <N>\n\
     audio-load: --input <midi> 或 --notes N [--sf <path>]\n\
     audio-render: [--scenario piano|rate|short|burst|pedal|layers|sf2] [--notes N] [--seconds S]\n\
                   [--rate N] [--gate-ms MS] [--keys N] [--per-key N] [--max-voices N]\n\
                   [--sf <path>] [--bit-depth 16|24|32f] [--breakdown] [--prof-mode 0..3]\n\
     edit: --notes N --tracks T --rounds N（基础编辑 / Undo / Redo 核心基准）\n\
     quick: --notes N --tracks T --rounds N [--no-history]（编辑 + MIDI 快速回归）\n\
     baseline: --notes N --rounds N [--baseline <path>]（显式写入基线）\n\
     compare: [--base <commit|json|baseline>] [--current <json>] [--notes N] [--rounds N]\n\
     report: [--history <path>] [--output <html>]"
}

fn git_commit() -> String {
    std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "unknown".into())
}

fn unix_cpu_and_peak_rss() -> (f64, f64) {
    #[cfg(unix)]
    unsafe {
        let mut ru: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut ru) != 0 {
            return (0.0, 0.0);
        }
        let user = ru.ru_utime.tv_sec as f64 + ru.ru_utime.tv_usec as f64 / 1e6;
        let sys = ru.ru_stime.tv_sec as f64 + ru.ru_stime.tv_usec as f64 / 1e6;
        let peak_rss_mb = if cfg!(target_os = "macos") {
            ru.ru_maxrss as f64 / (1024.0 * 1024.0)
        } else {
            ru.ru_maxrss as f64 / 1024.0
        };
        (user + sys, peak_rss_mb)
    }
    #[cfg(not(unix))]
    {
        (0.0, 0.0)
    }
}

fn current_rss_mb() -> f64 {
    let Ok(mut sys) = sysinfo::System::new() else {
        return 0.0;
    };
    let Ok(pid) = sysinfo::get_current_pid() else {
        return 0.0;
    };
    let _ = sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), false);
    sys.process(pid)
        .map(|p| p.memory() as f64 / 1_048_576.0)
        .unwrap_or(0.0)
}

struct TempMonitor {
    stop: Arc<AtomicBool>,
    peak: Arc<AtomicU64>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl TempMonitor {
    fn start(dir: PathBuf) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let peak = Arc::new(AtomicU64::new(0));
        let stop_thread = Arc::clone(&stop);
        let peak_thread = Arc::clone(&peak);
        let handle = std::thread::spawn(move || {
            while !stop_thread.load(Ordering::Relaxed) {
                let mut total = 0u64;
                if let Ok(entries) = std::fs::read_dir(&dir) {
                    for entry in entries.flatten() {
                        let name = entry.file_name();
                        if !name.to_string_lossy().starts_with('.') {
                            continue;
                        }
                        if let Ok(meta) = entry.metadata() {
                            total = total.saturating_add(meta.len());
                        }
                    }
                }
                peak_thread.fetch_max(total, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        Self {
            stop,
            peak,
            handle: Some(handle),
        }
    }

    fn finish(mut self) -> f64 {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        self.peak.load(Ordering::Relaxed) as f64 / 1_048_576.0
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Result<Self, String> {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path =
            std::env::temp_dir().join(format!("yinhe-bench-{tag}-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(&path).map_err(|e| format!("创建临时目录失败: {e}"))?;
        Ok(Self(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct StageTimer {
    start: Instant,
    current: Option<(&'static str, Instant)>,
    durations: BTreeMap<String, f64>,
}

impl StageTimer {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            current: None,
            durations: BTreeMap::new(),
        }
    }

    fn enter(&mut self, stage: &'static str) {
        let now = Instant::now();
        self.close_current(now);
        if self.current.as_ref().is_none_or(|(name, _)| *name != stage) {
            self.current = Some((stage, now));
        }
    }

    fn close_current(&mut self, now: Instant) {
        if let Some((name, since)) = self.current.take() {
            *self.durations.entry(name.to_string()).or_default() +=
                now.saturating_duration_since(since).as_secs_f64() * 1000.0;
        }
    }

    fn finish(mut self) -> (BTreeMap<String, f64>, f64) {
        let now = Instant::now();
        self.close_current(now);
        let total = now.saturating_duration_since(self.start).as_secs_f64() * 1000.0;
        (self.durations, total)
    }
}

fn synth_model(notes: u64, tracks: usize) -> YinModel {
    synth_model_with_aux(notes, tracks, 0, 0)
}

fn synth_model_with_aux(
    notes: u64,
    tracks: usize,
    cc_per_track: u64,
    lyrics_per_track: u64,
) -> YinModel {
    let tracks = tracks.max(1);
    let mut track_objs = Vec::with_capacity(tracks);
    for i in 0..tracks {
        let mut t = TrackData::new((i & 0x0F) as u8, 0);
        t.name = format!("Bench {i}");
        if cc_per_track > 0 {
            let events = (0..cc_per_track)
                .map(|j| yinhe_types::AutomationEvent {
                    id: 0,
                    tick: (j as u32).saturating_mul(10),
                    value: ((j % 128) as f32) / 127.0,
                    shape: yinhe_types::SegmentShape::Step,
                })
                .collect();
            t.automation_lanes.push(yinhe_types::AutomationLane {
                target: yinhe_types::AutomationTarget::CC { controller: 7 },
                track: i as u16,
                events,
            });
        }
        if lyrics_per_track > 0 {
            t.lyrics = (0..lyrics_per_track)
                .map(|j| yinhe_types::LyricsEvent {
                    tick: (j as u32).saturating_mul(10),
                    text: format!("lyric {j}"),
                })
                .collect();
        }
        track_objs.push(Arc::new(t));
    }
    let mut model = YinModel {
        tracks: track_objs,
        meta: ProjectMeta {
            ppq: 480,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    let mut per_track = vec![Vec::new(); tracks];
    let mut seed = 0x1234_5678u32;
    for i in 0..notes {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let start = (i as u32).saturating_mul(10);
        let len = 5 + ((seed >> 24) & 0x1F);
        per_track[(i as usize) % tracks].push(NoteEvent {
            id: 0,
            start_tick: start,
            end_tick: start.saturating_add(len),
            key: 21 + ((seed >> 16) % 88) as u8,
            velocity: 20 + ((seed >> 8) % 108) as u8,
        });
    }
    model.load_track_notes(per_track);
    model.rebuild();
    model
}

fn load_or_synth_model(
    args: &Args,
    default_notes: u64,
) -> Result<(YinModel, String, bool), String> {
    if let Some(path) = args.value("input") {
        let t = Instant::now();
        let mut model = yinhe_midi::parse_path(path).map_err(|e| format!("解析失败: {e}"))?;
        model.rebuild();
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        eprintln!("[setup] parsed {} in {:.1}ms", path, ms);
        return Ok((model, path.to_string(), true));
    }
    let notes = args.u64("notes", default_notes)?;
    let tracks = args.u64("tracks", 1)? as usize;
    let cc = args.u64("cc", 0)?;
    let lyrics = args.u64("lyrics", 0)?;
    let t = Instant::now();
    let model = synth_model_with_aux(notes, tracks, cc, lyrics);
    eprintln!(
        "[setup] synth model notes={} tracks={} cc={} lyrics={} in {:.1}ms",
        notes,
        tracks,
        cc,
        lyrics,
        t.elapsed().as_secs_f64() * 1000.0
    );
    let scenario = if cc > 0 || lyrics > 0 {
        format!("synth:{notes}x{tracks}+cc{cc}+lyrics{lyrics}")
    } else {
        format!("synth:{notes}x{tracks}")
    };
    Ok((model, scenario, false))
}

fn insert_stages(m: &mut Map<String, Value>, stages: BTreeMap<String, f64>) {
    m.insert(
        "stages_ms".into(),
        serde_json::to_value(stages).unwrap_or(Value::Null),
    );
}

fn cmd_midi_load(args: &Args) -> Result<Value, String> {
    let input = args
        .value("input")
        .or_else(|| args.positionals.first().map(String::as_str))
        .ok_or_else(|| "midi-load 需要 --input <midi>".to_string())?;
    let cpu0 = unix_cpu_and_peak_rss().0;
    let rss_before = current_rss_mb();
    let t = Instant::now();
    let model = yinhe_midi::parse_path(input).map_err(|e| format!("解析失败: {e}"))?;
    let wall_ms = t.elapsed().as_secs_f64() * 1000.0;
    let (cpu1, peak_rss) = unix_cpu_and_peak_rss();
    let bytes = std::fs::metadata(input).map(|m| m.len()).unwrap_or(0);
    let notes = model.view_note_count();
    Ok(json!({
        "command": "midi-load",
        "scenario": input,
        "commit": git_commit(),
        "wall_ms": wall_ms,
        "cpu_ms": (cpu1 - cpu0) * 1000.0,
        "rss_before_mb": rss_before,
        "peak_rss_mb": peak_rss,
        "input_bytes": bytes,
        "notes": notes,
        "tracks": model.tracks.len(),
        "notes_per_s": notes as f64 / (wall_ms / 1000.0).max(1e-9),
    }))
}

fn cmd_midi_export(args: &Args) -> Result<Value, String> {
    let (model, scenario, from_real) = load_or_synth_model(args, DEFAULT_NOTES)?;
    let notes = model.view_note_count();
    let tracks = model.tracks.len();
    let dir = TempDir::new("midi-export")?;
    let out = dir.path().join("out.mid");
    let tmp_monitor = TempMonitor::start(dir.path().to_path_buf());
    let opts = yinhe_midi::MidiExportOptions {
        dedup_overlaps: args.flag("dedup"),
        ..Default::default()
    };
    let (cpu0, _) = unix_cpu_and_peak_rss();
    let rss_before = current_rss_mb();
    let start = Instant::now();
    let mut timer = StageTimer::new();
    let mut callbacks = 0u32;
    yinhe_midi::write_to_file_with_progress(&model, &out, &opts, |p| {
        callbacks += 1;
        let stage = match p.stage {
            yinhe_midi::MidiExportStage::Indexing => "indexing",
            yinhe_midi::MidiExportStage::Dedup => "dedup",
            yinhe_midi::MidiExportStage::Writing => "writing",
        };
        timer.enter(stage);
    })
    .map_err(|e| format!("导出失败: {e}"))?;
    let (stages, measured_ms) = timer.finish();
    let temp_peak_mb = tmp_monitor.finish();
    let (cpu1, peak_rss) = unix_cpu_and_peak_rss();
    let wall_ms = start.elapsed().as_secs_f64() * 1000.0;
    let output_bytes = std::fs::metadata(&out)
        .map(|m| m.len())
        .map_err(|e| format!("读取输出失败: {e}"))?;
    let verify = if args.flag("verify") || !from_real {
        let parsed = yinhe_midi::parse_path(&out).map_err(|e| format!("回读校验失败: {e}"))?;
        let ok = parsed.view_note_count() == notes;
        Some(ok)
    } else {
        None
    };
    let mut m = Map::new();
    m.insert("command".into(), json!("midi-export"));
    m.insert("scenario".into(), json!(scenario));
    m.insert("commit".into(), json!(git_commit()));
    m.insert("wall_ms".into(), json!(wall_ms));
    m.insert("measured_ms".into(), json!(measured_ms));
    m.insert("cpu_ms".into(), json!((cpu1 - cpu0) * 1000.0));
    m.insert("rss_before_mb".into(), json!(rss_before));
    m.insert("peak_rss_mb".into(), json!(peak_rss));
    m.insert("notes".into(), json!(notes));
    m.insert("tracks".into(), json!(tracks));
    m.insert("output_bytes".into(), json!(output_bytes));
    m.insert("temp_peak_mb".into(), json!(temp_peak_mb));
    m.insert("progress_callbacks".into(), json!(callbacks));
    m.insert(
        "notes_per_s".into(),
        json!(notes as f64 / (wall_ms / 1000.0).max(1e-9)),
    );
    m.insert(
        "output_mb_s".into(),
        json!(output_bytes as f64 / 1_048_576.0 / (wall_ms / 1000.0).max(1e-9)),
    );
    insert_stages(&mut m, stages);
    m.insert("correctness".into(), json!(verify));
    Ok(Value::Object(m))
}

fn cmd_midi_merge(args: &Args) -> Result<Value, String> {
    let total_notes = args.u64("notes", 600_000)?;
    let projects = args.u64("projects", 3)?.max(1);
    let per = (total_notes / projects).max(1);
    let tracks = args.u64("tracks", 1)?.max(1) as usize;
    let dir = TempDir::new("midi-merge")?;
    let mut yin_paths = Vec::new();
    let setup_start = Instant::now();
    for p in 0..projects {
        let mut one = synth_model(per, tracks);
        one.meta.name = format!("Bench Project {p}");
        let path = dir.path().join(format!("p{p}.yin"));
        yinhe_yin::save_yin(&one, &path).map_err(|e| format!("准备 .yin 失败: {e}"))?;
        yin_paths.push(path.to_string_lossy().to_string());
    }
    eprintln!(
        "[setup] prepared {} yin projects in {:.1}ms",
        projects,
        setup_start.elapsed().as_secs_f64() * 1000.0
    );
    let out = dir.path().join("merged.mid");
    let tmp_monitor = TempMonitor::start(dir.path().to_path_buf());
    let (cpu0, _) = unix_cpu_and_peak_rss();
    let rss_before = current_rss_mb();
    let start = Instant::now();
    let mut merge_timer = StageTimer::new();
    let merged =
        yinhe_editor_core::multi_project_midi::load_and_merge_yin_files_for_midi(&yin_paths, |f| {
            if f <= 0.0 {
                merge_timer.enter("load_merge");
            } else if f >= 0.75 {
                merge_timer.enter("finish_sort");
            }
        })
        .map_err(|e| format!("合并失败: {e}"))?;
    let (merge_stages, merge_ms) = merge_timer.finish();
    let merged_notes = merged.view_note_count();
    let merged_tracks = merged.tracks.len();
    let mut export_timer = StageTimer::new();
    yinhe_midi::write_to_file_with_progress(
        &merged,
        &out,
        &yinhe_midi::MidiExportOptions::default(),
        |p| {
            let stage = match p.stage {
                yinhe_midi::MidiExportStage::Indexing => "export_indexing",
                yinhe_midi::MidiExportStage::Dedup => "export_dedup",
                yinhe_midi::MidiExportStage::Writing => "export_writing",
            };
            export_timer.enter(stage);
        },
    )
    .map_err(|e| format!("写出失败: {e}"))?;
    let (export_stages, export_ms) = export_timer.finish();
    let temp_peak_mb = tmp_monitor.finish();
    let (cpu1, peak_rss) = unix_cpu_and_peak_rss();
    let wall_ms = start.elapsed().as_secs_f64() * 1000.0;
    let output_bytes = std::fs::metadata(&out)
        .map(|m| m.len())
        .map_err(|e| format!("读取输出失败: {e}"))?;
    let parsed = yinhe_midi::parse_path(&out).map_err(|e| format!("回读校验失败: {e}"))?;
    let mut stages = merge_stages;
    stages.extend(export_stages);
    let mut m = Map::new();
    m.insert("command".into(), json!("midi-merge"));
    m.insert(
        "scenario".into(),
        json!(format!("{} projects/{total_notes} notes", projects)),
    );
    m.insert("commit".into(), json!(git_commit()));
    m.insert("wall_ms".into(), json!(wall_ms));
    m.insert("merge_ms".into(), json!(merge_ms));
    m.insert("export_ms".into(), json!(export_ms));
    m.insert("cpu_ms".into(), json!((cpu1 - cpu0) * 1000.0));
    m.insert("rss_before_mb".into(), json!(rss_before));
    m.insert("peak_rss_mb".into(), json!(peak_rss));
    m.insert("notes".into(), json!(merged_notes));
    m.insert("tracks".into(), json!(merged_tracks));
    m.insert("output_bytes".into(), json!(output_bytes));
    m.insert("temp_peak_mb".into(), json!(temp_peak_mb));
    m.insert(
        "notes_per_s".into(),
        json!(merged_notes as f64 / (wall_ms / 1000.0).max(1e-9)),
    );
    m.insert(
        "correctness".into(),
        json!({"note_count_match": parsed.view_note_count() == merged_notes}),
    );
    insert_stages(&mut m, stages);
    Ok(Value::Object(m))
}

fn cmd_archive_export(args: &Args) -> Result<Value, String> {
    let format = match args.value("format").unwrap_or("7z") {
        "zip" => yinhe_editor_core::midi_7z::MidiArchiveFormat::Zip,
        "7z" => yinhe_editor_core::midi_7z::MidiArchiveFormat::SevenZ,
        other => return Err(format!("不支持的格式: {other}")),
    };
    let cancel_ms = args.u64("cancel-ms", 0)?;
    let (model, scenario, _) = load_or_synth_model(args, 300_000)?;
    let notes = model.view_note_count();
    let dir = TempDir::new("archive-export")?;
    let out = dir.path().join(format!("out.{}", format.extension()));
    if cancel_ms > 0 {
        std::fs::write(&out, b"old-target").map_err(|e| format!("准备旧目标失败: {e}"))?;
    }
    let tmp_monitor = TempMonitor::start(dir.path().to_path_buf());
    let cancel = Arc::new(AtomicBool::new(false));
    let pause = AtomicBool::new(false);
    let requested_at = Arc::new(std::sync::Mutex::new(None::<Instant>));
    let canceller = if cancel_ms > 0 {
        let cancel = Arc::clone(&cancel);
        let requested_at = Arc::clone(&requested_at);
        Some(std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(cancel_ms));
            *requested_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            cancel.store(true, Ordering::Relaxed);
        }))
    } else {
        None
    };
    let (cpu0, _) = unix_cpu_and_peak_rss();
    let rss_before = current_rss_mb();
    let start = Instant::now();
    let mut timer = StageTimer::new();
    let result = yinhe_editor_core::midi_7z::export_midi_archive(
        &model,
        &out,
        format,
        &yinhe_midi::MidiExportOptions::default(),
        &pause,
        &cancel,
        |p| {
            if format == yinhe_editor_core::midi_7z::MidiArchiveFormat::Zip {
                timer.enter("stream_compress");
            } else if p < 0.5 {
                timer.enter("midi");
            } else if p > 0.5 {
                timer.enter("compress");
            }
        },
    );
    if let Some(handle) = canceller {
        let _ = handle.join();
    }
    let (stages, measured_ms) = timer.finish();
    let temp_peak_mb = tmp_monitor.finish();
    let (cpu1, peak_rss) = unix_cpu_and_peak_rss();
    let wall_ms = start.elapsed().as_secs_f64() * 1000.0;
    let finish_at = Instant::now();
    let cancel_latency_ms = requested_at
        .lock()
        .ok()
        .and_then(|v| *v)
        .map(|t| finish_at.saturating_duration_since(t).as_secs_f64() * 1000.0);
    if result.is_err() && cancel_ms == 0 {
        return Err(format!(
            "归档导出失败: {}",
            result.err().unwrap_or_default()
        ));
    }
    let output_bytes = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
    let hidden_temp_files = std::fs::read_dir(dir.path())
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with('.'))
                .count()
        })
        .unwrap_or(0);
    let magic_ok = if result.is_ok() {
        let mut magic = [0u8; 6];
        use std::io::Read;
        if let Ok(mut f) = std::fs::File::open(&out) {
            let _ = f.read(&mut magic);
        }
        match format {
            yinhe_editor_core::midi_7z::MidiArchiveFormat::SevenZ => {
                magic == [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]
            }
            yinhe_editor_core::midi_7z::MidiArchiveFormat::Zip => &magic[..2] == b"PK",
        }
    } else {
        false
    };
    let target_preserved = if cancel_ms > 0 {
        Some(
            std::fs::read(&out)
                .map(|b| b == b"old-target")
                .unwrap_or(false),
        )
    } else {
        None
    };
    let mut m = Map::new();
    m.insert("command".into(), json!("archive-export"));
    m.insert(
        "scenario".into(),
        json!(format!("{scenario} -> {}", format.extension())),
    );
    m.insert("commit".into(), json!(git_commit()));
    m.insert("wall_ms".into(), json!(wall_ms));
    m.insert("measured_ms".into(), json!(measured_ms));
    m.insert("cpu_ms".into(), json!((cpu1 - cpu0) * 1000.0));
    m.insert("rss_before_mb".into(), json!(rss_before));
    m.insert("peak_rss_mb".into(), json!(peak_rss));
    m.insert("notes".into(), json!(notes));
    m.insert("output_bytes".into(), json!(output_bytes));
    m.insert("temp_peak_mb".into(), json!(temp_peak_mb));
    m.insert("hidden_temp_files_left".into(), json!(hidden_temp_files));
    m.insert("cancel_requested".into(), json!(cancel_ms > 0));
    m.insert(
        "cancel_result".into(),
        json!(result.as_ref().err().cloned()),
    );
    m.insert("cancel_latency_ms".into(), json!(cancel_latency_ms));
    m.insert("target_preserved".into(), json!(target_preserved));
    m.insert(
        "correctness".into(),
        json!({
            "magic_ok": magic_ok,
            "target_preserved": target_preserved,
            "no_temp_left": hidden_temp_files == 0,
        }),
    );
    insert_stages(&mut m, stages);
    Ok(Value::Object(m))
}

fn cmd_flp_export(args: &Args) -> Result<Value, String> {
    let format = args.value("format").unwrap_or("flp").to_string();
    let (model, scenario, _) = load_or_synth_model(args, DEFAULT_NOTES)?;
    let notes = model.view_note_count();
    let dir = TempDir::new("flp-export")?;
    let out = dir.path().join(format!("out.{format}"));
    let tmp_monitor = TempMonitor::start(dir.path().to_path_buf());
    let (cpu0, _) = unix_cpu_and_peak_rss();
    let rss_before = current_rss_mb();
    let start = Instant::now();
    let mut timer = StageTimer::new();
    let mut stats = match format.as_str() {
        "flp" => yinhe_flp::write_to_file_with_progress(&model, &out, |p| {
            timer.enter(stage_name(p.stage));
        })
        .map_err(|e| format!("FLP 导出失败: {e}"))?,
        "zip" => yinhe_flp::write_zip_to_file_with_progress(&model, &out, |p| {
            timer.enter(stage_name(p.stage));
        })
        .map_err(|e| format!("FLP ZIP 导出失败: {e}"))?,
        other => return Err(format!("不支持的 FLP 格式: {other}")),
    };
    let (stages, measured_ms) = timer.finish();
    let temp_peak_mb = tmp_monitor.finish();
    let (cpu1, peak_rss) = unix_cpu_and_peak_rss();
    let wall_ms = start.elapsed().as_secs_f64() * 1000.0;
    let output_bytes = std::fs::metadata(&out)
        .map(|m| m.len())
        .map_err(|e| format!("读取输出失败: {e}"))?;
    stats.bytes = output_bytes;
    let magic_ok = {
        use std::io::Read;
        let mut buf = [0u8; 4];
        if let Ok(mut f) = std::fs::File::open(&out) {
            let _ = f.read_exact(&mut buf);
        }
        if format == "flp" {
            &buf == b"FLhd"
        } else {
            &buf[..2] == b"PK"
        }
    };
    let mut m = Map::new();
    m.insert("command".into(), json!("flp-export"));
    m.insert("scenario".into(), json!(format!("{scenario} -> {format}")));
    m.insert("commit".into(), json!(git_commit()));
    m.insert("wall_ms".into(), json!(wall_ms));
    m.insert("measured_ms".into(), json!(measured_ms));
    m.insert("cpu_ms".into(), json!((cpu1 - cpu0) * 1000.0));
    m.insert("rss_before_mb".into(), json!(rss_before));
    m.insert("peak_rss_mb".into(), json!(peak_rss));
    m.insert("notes".into(), json!(stats.notes.max(notes)));
    m.insert("tracks".into(), json!(stats.patterns));
    m.insert("channels".into(), json!(stats.channels));
    m.insert("output_bytes".into(), json!(output_bytes));
    m.insert("temp_peak_mb".into(), json!(temp_peak_mb));
    m.insert("correctness".into(), json!({"magic_ok": magic_ok}));
    insert_stages(&mut m, stages);
    Ok(Value::Object(m))
}

fn stage_name(stage: yinhe_flp::FlpExportStage) -> &'static str {
    match stage {
        yinhe_flp::FlpExportStage::Indexing => "indexing",
        yinhe_flp::FlpExportStage::Sorting => "sorting",
        yinhe_flp::FlpExportStage::Writing => "writing",
        yinhe_flp::FlpExportStage::Compressing => "compressing",
    }
}

fn cmd_project_save(args: &Args) -> Result<Value, String> {
    let (model, scenario, _) = load_or_synth_model(args, DEFAULT_NOTES)?;
    let notes = model.view_note_count();
    let dir = TempDir::new("project-save")?;
    let out = dir.path().join("out.yin");
    let tmp_monitor = TempMonitor::start(dir.path().to_path_buf());
    let project = yinhe_yin::ProjectFile::from_meta(&model.meta);
    let mapping = yinhe_yin::MappingFile::from_tracks(&model.tracks);
    let (cpu0, _) = unix_cpu_and_peak_rss();
    let rss_before = current_rss_mb();
    let start = Instant::now();
    let mut timer = StageTimer::new();
    yinhe_yin::save_yin_with_files_progress(&model, &out, &project, &mapping, None, |p| {
        timer.enter(match p.stage {
            yinhe_yin::YinProgressStage::Collect => "collect",
            yinhe_yin::YinProgressStage::Sort => "sort",
            yinhe_yin::YinProgressStage::Compress => "compress",
            _ => "other",
        });
    })
    .map_err(|e| format!("保存失败: {e}"))?;
    let (stages, measured_ms) = timer.finish();
    let temp_peak_mb = tmp_monitor.finish();
    let (cpu1, peak_rss) = unix_cpu_and_peak_rss();
    let wall_ms = start.elapsed().as_secs_f64() * 1000.0;
    let output_bytes = std::fs::metadata(&out)
        .map(|m| m.len())
        .map_err(|e| format!("读取输出失败: {e}"))?;
    let loaded = yinhe_yin::load_yin(&out).map_err(|e| format!("回读校验失败: {e}"))?;
    let mut m = Map::new();
    m.insert("command".into(), json!("project-save"));
    m.insert("scenario".into(), json!(scenario));
    m.insert("commit".into(), json!(git_commit()));
    m.insert("wall_ms".into(), json!(wall_ms));
    m.insert("measured_ms".into(), json!(measured_ms));
    m.insert("cpu_ms".into(), json!((cpu1 - cpu0) * 1000.0));
    m.insert("rss_before_mb".into(), json!(rss_before));
    m.insert("peak_rss_mb".into(), json!(peak_rss));
    m.insert("notes".into(), json!(notes));
    m.insert("output_bytes".into(), json!(output_bytes));
    m.insert("temp_peak_mb".into(), json!(temp_peak_mb));
    m.insert(
        "correctness".into(),
        json!({"note_count_match": loaded.view_note_count() == notes}),
    );
    insert_stages(&mut m, stages);
    Ok(Value::Object(m))
}

fn resolve_default_sf(args: &Args) -> Option<String> {
    args.value("sf").map(str::to_string).or_else(|| {
        let p = PathBuf::from(
            "/Users/jieneng/Music/Soundfonts/Starry Studio Grand v2.7~/Presets/A_Standard/Studio Grand - Standard (No Hammer).sfz",
        );
        p.exists().then(|| p.to_string_lossy().to_string())
    })
}

fn start_audio_engine(
    model: &Arc<YinModel>,
    sf: Option<&str>,
) -> Result<(yinhe_audio::CpalAudioHandle, String), String> {
    let layout = yinhe_audio::channels_for_model(model);
    let handle = yinhe_audio::spawn_cpal_audio(
        48_000,
        layout.clone(),
        yinhe_audio::BufferSize::Default,
        None,
        yinhe_types::Interpolation::default(),
    )
    .map_err(|e| format!("启动音频系统失败: {e}"))?;
    handle.handle.send(yinhe_audio::AudioCommand::LoadModel {
        model: Arc::clone(model),
    });
    let sf_used = if let Some(sf_path) = sf {
        let configs: Vec<(u8, Vec<String>)> = (0..layout.num_channels())
            .filter(|&ch| layout.is_active(ch as usize))
            .map(|ch| (ch as u8, vec![sf_path.to_string()]))
            .collect();
        handle
            .handle
            .send(yinhe_audio::AudioCommand::SetSoundFonts {
                configs: Box::new(configs),
            });
        sf_path.to_string()
    } else {
        "none".into()
    };
    let ready_deadline = Instant::now() + Duration::from_secs(20);
    while !handle.handle.audio_ready() {
        if Instant::now() > ready_deadline {
            return Err("等待音频就绪超时".into());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok((handle, sf_used))
}

fn cmd_audio_load(args: &Args) -> Result<Value, String> {
    let (model, scenario, _) = load_or_synth_model(args, 1000)?;
    let model = Arc::new(model);
    let notes = model.view_note_count();
    let sf = resolve_default_sf(args);
    let dir = TempDir::new("audio-load")?;
    let tmp_monitor = TempMonitor::start(dir.path().to_path_buf());
    let (cpu0, _) = unix_cpu_and_peak_rss();
    let rss_before = current_rss_mb();
    let start = Instant::now();
    let (_handle, sf_used) = start_audio_engine(&model, sf.as_deref())?;
    let temp_peak_mb = tmp_monitor.finish();
    let (cpu1, peak_rss) = unix_cpu_and_peak_rss();
    let wall_ms = start.elapsed().as_secs_f64() * 1000.0;
    Ok(json!({
        "command": "audio-load",
        "scenario": format!("{scenario} / {sf_used}"),
        "commit": git_commit(),
        "wall_ms": wall_ms,
        "cpu_ms": (cpu1 - cpu0) * 1000.0,
        "rss_before_mb": rss_before,
        "peak_rss_mb": peak_rss,
        "notes": notes,
        "soundfont": sf_used,
        "output_bytes": 0,
        "temp_peak_mb": temp_peak_mb,
        "correctness": {"audio_ready": true},
    }))
}

fn audio_scenario_seconds(args: &Args, scenario: &str) -> Result<f64, String> {
    if let Some(v) = args.value("seconds") {
        let seconds: f64 = v
            .parse()
            .map_err(|_| format!("参数 --seconds 非数字: {v}"))?;
        if seconds <= 0.0 {
            return Err("参数 --seconds 必须为正".into());
        }
        return Ok(seconds);
    }
    Ok(match scenario {
        "piano" | "short" | "pedal" => 10.0,
        "rate" | "burst" | "layers" => 1.0,
        "sf2" => 3.0,
        _ => 10.0,
    })
}

fn parse_ms_ticks(value: &str, ticks_per_sec: f64) -> Result<u32, String> {
    let ms: f64 = value
        .parse()
        .map_err(|_| format!("参数 --gate-ms 非数字: {value}"))?;
    if ms <= 0.0 {
        return Err("参数 --gate-ms 必须为正".into());
    }
    Ok(((ms / 1000.0) * ticks_per_sec).round().max(1.0) as u32)
}

fn apply_pedal_lane(track: &mut TrackData, end_tick: u32) {
    track.automation_lanes.push(yinhe_types::AutomationLane {
        target: yinhe_types::AutomationTarget::CC { controller: 64 },
        track: 0,
        events: vec![
            yinhe_types::AutomationEvent {
                id: 0,
                tick: 0,
                value: 1.0,
                shape: yinhe_types::SegmentShape::Step,
            },
            yinhe_types::AutomationEvent {
                id: 0,
                tick: end_tick,
                value: 0.0,
                shape: yinhe_types::SegmentShape::Step,
            },
        ],
    });
}

/// 构造 audio-render 的场景模型，返回 `(model, 场景描述, 音符数)`。
fn build_audio_render_model(args: &Args) -> Result<(YinModel, String, u64), String> {
    let scenario = args.value("scenario").unwrap_or("piano");
    let ppq = 480u32;
    let ticks_per_sec = ppq as f64 * 2.0;
    let seconds = audio_scenario_seconds(args, scenario)?;
    let end_tick = ((seconds * ticks_per_sec).round() as u64).clamp(1, u64::from(u32::MAX)) as u32;

    if scenario == "piano" {
        let notes_n = args.u64("notes", 50_000)?;
        let mut model = YinModel {
            tracks: vec![Arc::new({
                let mut t = TrackData::new(0, 0);
                t.name = "Audio Bench".into();
                t
            })],
            meta: ProjectMeta {
                ppq,
                ..ProjectMeta::default()
            },
            ..Default::default()
        };
        let notes: Vec<NoteEvent> = (0..notes_n)
            .map(|i| {
                let start = (i * end_tick as u64 / notes_n.max(1)) as u32;
                NoteEvent {
                    id: 0,
                    start_tick: start,
                    end_tick: start.saturating_add(ppq / 2),
                    key: 48 + (i % 25) as u8,
                    velocity: 80 + (i % 40) as u8,
                }
            })
            .collect();
        model.load_track_notes(vec![notes]);
        model.rebuild();
        let desc = format!("piano {notes_n} notes / {seconds}s");
        return Ok((model, desc, notes_n));
    }

    if scenario == "sf2" {
        let notes_n = args.u64("notes", 50_000)?;
        let gate_ticks = match args.value("gate-ms") {
            Some(v) => parse_ms_ticks(v, ticks_per_sec)?,
            None => 1,
        };
        let programs = [
            0u8, 4, 6, 11, 19, 24, 32, 33, 40, 42, 46, 48, 56, 60, 68, 73,
        ];
        let mut tracks = Vec::with_capacity(programs.len());
        for (ch, program) in programs.iter().enumerate() {
            let mut t = TrackData::new(0, ch as u8);
            t.name = format!("Bench Ch{ch} P{program}");
            t.program_change = vec![yinhe_types::PcEvent {
                tick: 0,
                program: *program,
                bank_msb: 0,
                bank_lsb: 0,
            }];
            tracks.push(Arc::new(t));
        }
        let mut per_track: Vec<Vec<NoteEvent>> = vec![Vec::new(); tracks.len()];
        for i in 0..notes_n {
            let track = (i as usize) % tracks.len();
            let start = (i as u128 * end_tick as u128 / (notes_n.max(1) as u128)) as u32;
            per_track[track].push(NoteEvent {
                id: 0,
                start_tick: start,
                end_tick: start.saturating_add(gate_ticks),
                key: 36 + (i % 61) as u8,
                velocity: 64 + (i % 64) as u8,
            });
        }
        let mut model = YinModel {
            tracks,
            meta: ProjectMeta {
                ppq,
                ..ProjectMeta::default()
            },
            ..Default::default()
        };
        model.load_track_notes(per_track);
        model.rebuild();
        let desc = format!("sf2 16-ch {notes_n} notes / {seconds}s");
        return Ok((model, desc, notes_n));
    }

    let rate_arg = match args.value("rate") {
        Some(v) => {
            let rate: f64 = v.parse().map_err(|_| format!("参数 --rate 非数字: {v}"))?;
            if rate <= 0.0 {
                return Err("参数 --rate 必须为正".into());
            }
            Some(rate)
        }
        None => None,
    };
    let notes_n = match scenario {
        "rate" => {
            let rate = rate_arg.unwrap_or(args.u64("notes", 10_000)? as f64 / seconds);
            (rate * seconds).round().max(1.0) as u64
        }
        "short" | "pedal" | "layers" => match rate_arg {
            Some(rate) => (rate * seconds).round().max(1.0) as u64,
            None => args.u64("notes", 50_000)?,
        },
        "burst" => args.u64("notes", 100_000)?,
        other => return Err(format!("不支持的 audio-render 场景: {other}")),
    };

    let keys = match args.value("keys") {
        Some(v) => v
            .parse::<u64>()
            .map_err(|_| format!("参数 --keys 非整数: {v}"))?
            .clamp(1, if scenario == "burst" { 128 } else { 92 }) as usize,
        None => match scenario {
            "burst" => 128,
            _ => 61,
        },
    };
    let gate_ticks = match args.value("gate-ms") {
        Some(v) => parse_ms_ticks(v, ticks_per_sec)?,
        None => match scenario {
            "burst" => 1,
            _ => ((ticks_per_sec / 1000.0).round()).max(1.0) as u32,
        },
    };
    let rate_for_starts = rate_arg.unwrap_or_else(|| notes_n as f64 / seconds);
    let notes: Vec<NoteEvent> = (0..notes_n)
        .map(|i| {
            let start = if scenario == "burst" {
                0
            } else if scenario == "rate" {
                ((i as f64 / rate_for_starts) * ticks_per_sec).floor() as u32
            } else {
                (i as u128 * end_tick as u128 / notes_n.max(1) as u128) as u32
            }
            .min(end_tick.saturating_sub(1));
            let key = if scenario == "burst" {
                (i as usize % keys) as u8
            } else {
                36 + (i as usize % keys) as u8
            };
            let velocity = if scenario == "burst" {
                (1 + (i.wrapping_mul(37).wrapping_add(i / 128) % 126)) as u8
            } else {
                80 + (i % 40) as u8
            };
            NoteEvent {
                id: 0,
                start_tick: start,
                end_tick: start.saturating_add(gate_ticks),
                key,
                velocity,
            }
        })
        .collect();
    let mut track = TrackData::new(0, 0);
    track.name = "Audio Bench".into();
    if scenario == "pedal" {
        apply_pedal_lane(&mut track, end_tick);
    }
    let mut model = YinModel {
        tracks: vec![Arc::new(track)],
        meta: ProjectMeta {
            ppq,
            ..ProjectMeta::default()
        },
        ..Default::default()
    };
    model.load_track_notes(vec![notes]);
    model.rebuild();
    let desc = format!("{scenario} {notes_n} notes / {seconds}s / keys={keys}");
    Ok((model, desc, notes_n))
}

fn resolve_audio_sf(args: &Args, scenario: &str) -> Option<String> {
    if let Some(sf) = args.value("sf") {
        return Some(sf.to_string());
    }
    let default = match scenario {
        "sf2" => "/Users/jieneng/Music/Soundfonts/GeneralUser-GS.sf2",
        "layers" => {
            "/Users/jieneng/Music/Soundfonts/Starry Studio Grand v2.7~/Presets/A_Standard/Studio Grand - Standard.sfz"
        }
        _ => {
            "/Users/jieneng/Music/Soundfonts/Starry Studio Grand v2.7~/Presets/A_Standard/Studio Grand - Standard (No Hammer).sfz"
        }
    };
    Path::new(default).exists().then(|| default.to_string())
}

fn audio_polyphony(args: &Args) -> Result<Option<yinhe_types::PolyphonyLimits>, String> {
    if args.value("per-key").is_none() && args.value("max-voices").is_none() {
        return Ok(None);
    }
    let per_key = match args.value("per-key") {
        Some(v) => {
            let n: usize = v
                .parse()
                .map_err(|_| format!("参数 --per-key 非整数: {v}"))?;
            (n > 0).then_some(n)
        }
        None => Some(yinhe_types::DEFAULT_KEY_VOICE_LIMIT),
    };
    let global = match args.value("max-voices") {
        Some(v) => v
            .parse::<usize>()
            .map_err(|_| format!("参数 --max-voices 非整数: {v}"))?
            .max(1),
        None => yinhe_types::DEFAULT_MAX_VOICES,
    };
    Ok(Some(yinhe_types::PolyphonyLimits::new(per_key, global)))
}

fn cmd_audio_render(args: &Args) -> Result<Value, String> {
    use std::sync::atomic::Ordering as AtomicOrdering;
    use yinhe_audio::export::{ExportProgress, WavBitDepth};
    let scenario_name = args.value("scenario").unwrap_or("piano").to_string();
    let (model, scenario_desc, notes_n) = build_audio_render_model(args)?;
    let seconds = audio_scenario_seconds(args, &scenario_name)?;
    let bit_depth = match args.value("bit-depth").unwrap_or("16") {
        "16" => WavBitDepth::Bit16,
        "24" => WavBitDepth::Bit24,
        "32f" => WavBitDepth::Bit32Float,
        other => return Err(format!("不支持的位深: {other}")),
    };
    let model = Arc::new(model);
    let sf = resolve_audio_sf(args, &scenario_name);
    let (handle, sf_used) = start_audio_engine(&model, sf.as_deref())?;
    if let Some(limits) = audio_polyphony(args)? {
        handle
            .handle
            .send(yinhe_audio::AudioCommand::SetPolyphony { limits });
    }
    let dir = TempDir::new("audio-render")?;
    let out = dir.path().join("out.wav");
    let progress = ExportProgress::new();
    let cancel = Arc::new(AtomicBool::new(false));
    let pause = Arc::new(AtomicBool::new(false));
    let tmp_monitor = TempMonitor::start(dir.path().to_path_buf());
    let breakdown = args.flag("breakdown");
    let prof_mode = match args.value("prof-mode") {
        Some(v) => v
            .parse::<u8>()
            .map_err(|_| format!("参数 --prof-mode 非整数: {v}"))?,
        None => 0,
    };
    if prof_mode > 3 {
        return Err(format!("参数 --prof-mode 只支持 0..=3: {prof_mode}"));
    }
    if breakdown {
        yinhe_audio::synth::cpu_synth::reset_prof_counters();
        yinhe_audio::synth::cpu_synth::set_prof_timing(true);
    }
    if prof_mode != 0 {
        yinhe_audio::synth::cpu_synth::CPU_PROFILE_MODE.store(prof_mode, Ordering::Relaxed);
    }
    let (cpu0, _) = unix_cpu_and_peak_rss();
    let rss_before = current_rss_mb();
    let start = Instant::now();
    handle.handle.send(yinhe_audio::AudioCommand::ExportStart {
        path: out.clone(),
        bit_depth,
        progress: Arc::clone(&progress),
        cancel,
        pause,
    });
    let max_voices = Arc::new(AtomicU64::new(0));
    let stop_poll = Arc::new(AtomicBool::new(false));
    let poller = {
        let progress = Arc::clone(&progress);
        let stop = Arc::clone(&stop_poll);
        let max_voices = Arc::clone(&max_voices);
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if let Ok(p) = progress.try_lock() {
                    max_voices.fetch_max(p.voice_count, Ordering::Relaxed);
                    if p.finished {
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        })
    };
    let deadline = Instant::now() + Duration::from_secs(110);
    loop {
        let finished = progress.try_lock().map(|p| p.finished).unwrap_or(false);
        if finished {
            break;
        }
        if Instant::now() > deadline {
            if breakdown {
                yinhe_audio::synth::cpu_synth::set_prof_timing(false);
            }
            return Err("音频导出超时".into());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    stop_poll.store(true, Ordering::Relaxed);
    let _ = poller.join();
    if breakdown {
        yinhe_audio::synth::cpu_synth::set_prof_timing(false);
    }
    if prof_mode != 0 {
        yinhe_audio::synth::cpu_synth::CPU_PROFILE_MODE.store(0, Ordering::Relaxed);
    }
    let (error, error_storage_full, peak_voices, render_ns, limiter_ns, write_ns) = {
        let p = progress.lock().unwrap();
        (
            p.error.clone(),
            p.error_storage_full,
            p.peak_voice_count,
            p.render_ns,
            p.limiter_ns,
            p.write_ns,
        )
    };
    if let Some(e) = error {
        return Err(format!(
            "音频导出失败(storage_full={error_storage_full}): {e}"
        ));
    }
    let temp_peak_mb = tmp_monitor.finish();
    let (cpu1, peak_rss) = unix_cpu_and_peak_rss();
    let wall_ms = start.elapsed().as_secs_f64() * 1000.0;
    let output_bytes = std::fs::metadata(&out)
        .map(|m| m.len())
        .map_err(|e| format!("读取输出失败: {e}"))?;
    let mut header = [0u8; 12];
    use std::io::Read;
    if let Ok(mut f) = std::fs::File::open(&out) {
        let _ = f.read_exact(&mut header);
    }
    let wav_ok = &header[0..4] == b"RIFF" && &header[8..12] == b"WAVE";
    let realtime = seconds / (wall_ms / 1000.0).max(1e-9);
    let breakdown_json = if breakdown {
        use yinhe_audio::synth::cpu_synth::{
            PROF_ADVANCE_NS, PROF_BLOCK_END_NS, PROF_DUE_RELEASE_NS, PROF_NOTE_OFF_NS,
            PROF_NOTE_ON_NS, PROF_ON_NEW_NS, PROF_ON_SELECT_NS, PROF_PAR_NS, PROF_REBUILD_NS,
            PROF_REDUCE_NS, PROF_RENDER_NS, PROF_RETAIN_NS, PROF_SEGMENTS, PROF_VOICE_CALLS,
            PROF_VOICE_FRAMES,
        };
        let load = |c: &AtomicU64| c.load(AtomicOrdering::Relaxed);
        let ms = |c: &AtomicU64| load(c) as f64 / 1e6;
        let par = load(&PROF_PAR_NS) as f64;
        let calls = load(&PROF_VOICE_CALLS).max(1);
        let frames = load(&PROF_VOICE_FRAMES).max(1);
        Some(json!({
            "render_ms": ms(&PROF_RENDER_NS),
            "par_ms": ms(&PROF_PAR_NS),
            "reduce_ms": ms(&PROF_REDUCE_NS),
            "block_end_ms": ms(&PROF_BLOCK_END_NS),
            "advance_ms": ms(&PROF_ADVANCE_NS),
            "retain_ms": ms(&PROF_RETAIN_NS),
            "rebuild_ms": ms(&PROF_REBUILD_NS),
            "note_on_ms": ms(&PROF_NOTE_ON_NS),
            "on_select_ms": ms(&PROF_ON_SELECT_NS),
            "on_new_ms": ms(&PROF_ON_NEW_NS),
            "note_off_ms": ms(&PROF_NOTE_OFF_NS),
            "due_release_ms": ms(&PROF_DUE_RELEASE_NS),
            "segments": load(&PROF_SEGMENTS),
            "voice_calls": load(&PROF_VOICE_CALLS),
            "voice_frames": load(&PROF_VOICE_FRAMES),
            "ns_per_call": par / calls as f64,
            "ns_per_frame": par / frames as f64,
        }))
    } else {
        None
    };
    let mut m = Map::new();
    m.insert("command".into(), json!("audio-render"));
    m.insert(
        "scenario".into(),
        json!(format!("{scenario_desc} / {sf_used}")),
    );
    m.insert("audio_scenario".into(), json!(scenario_name));
    m.insert("commit".into(), json!(git_commit()));
    m.insert("wall_ms".into(), json!(wall_ms));
    m.insert("cpu_ms".into(), json!((cpu1 - cpu0) * 1000.0));
    m.insert("rss_before_mb".into(), json!(rss_before));
    m.insert("peak_rss_mb".into(), json!(peak_rss));
    m.insert("notes".into(), json!(notes_n));
    m.insert("tracks".into(), json!(model.tracks.len()));
    m.insert("audio_seconds".into(), json!(seconds));
    m.insert("x_realtime".into(), json!(realtime));
    m.insert(
        "voice_count_max".into(),
        json!(peak_voices.max(max_voices.load(Ordering::Relaxed))),
    );
    m.insert("render_ms".into(), json!(render_ns as f64 / 1e6));
    m.insert("limiter_ms".into(), json!(limiter_ns as f64 / 1e6));
    m.insert("write_ms".into(), json!(write_ns as f64 / 1e6));
    m.insert("output_bytes".into(), json!(output_bytes));
    m.insert("temp_peak_mb".into(), json!(temp_peak_mb));
    m.insert("soundfont".into(), json!(sf_used));
    if let Some(b) = breakdown_json {
        m.insert("breakdown".into(), b);
    }
    m.insert("correctness".into(), json!({"wav_header_ok": wav_ok}));
    Ok(Value::Object(m))
}

fn main() {
    #[cfg(feature = "tracy")]
    let _tracy = tracy_client::Client::start();
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = raw.first().cloned() else {
        eprintln!("{}", usage());
        std::process::exit(2);
    };
    if command == "--help" || command == "help" || command == "-h" {
        println!("{}", usage());
        return;
    }
    let args = match Args::parse(&raw[1..]) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("{e}\n{}", usage());
            std::process::exit(2);
        }
    };
    if args.flag("help") {
        println!("{}", usage());
        return;
    }
    let result = match command.as_str() {
        "midi-load" => cmd_midi_load(&args),
        "midi-export" => cmd_midi_export(&args),
        "midi-merge" => cmd_midi_merge(&args),
        "archive-export" => cmd_archive_export(&args),
        "flp-export" => cmd_flp_export(&args),
        "project-save" => cmd_project_save(&args),
        "audio-load" => cmd_audio_load(&args),
        "audio-render" => cmd_audio_render(&args),
        "edit" => edit::cmd_edit(&args),
        "quick" => edit::cmd_quick(&args),
        "baseline" => perf_io::cmd_baseline(&args),
        "compare" => perf_io::cmd_compare(&args),
        "report" => perf_io::cmd_report(&args),
        other => Err(format!("未知基准: {other}")),
    };
    match result {
        Ok(value) => {
            println!("{}", value);
            if value.get("ok").and_then(Value::as_bool) == Some(false) {
                std::process::exit(1);
            }
        }
        Err(e) => {
            eprintln!("bench 失败: {e}");
            std::process::exit(1);
        }
    }
}
