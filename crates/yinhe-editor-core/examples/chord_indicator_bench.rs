//! 和弦指示器基线探针：按播放时间采样 `chord::indicator_text`，统计标签稳定性。
//!
//! 默认走播放读数，--raw 仅测原始识别。只读复用生产函数，不改生产代码。默认扫描 `/Users/jieneng/Music/MIDIs`，
//! 按文件体积分层选样、按内容去重，逐曲输出 TSV。
//!
//! ```text
//! cargo run --release -p yinhe-editor-core --example chord_indicator_bench
//! cargo run --release -p yinhe-editor-core --example chord_indicator_bench -- \
//!     --dir /Users/jieneng/Music/MIDIs --out /tmp/yhchord.tsv
//! ```
//!
//! 指标口径（同一首歌内，相邻采样点间隔相同）：
//! - `single`：指示器返回 None 且当前只有 1 个发声键（近似区分单音，不含轨道可见/静音过滤）
//! - `blank`：指示器返回 None 且当前 0 个发声键（空白）
//! - `unrecog`：返回 None，但同时发声 ≥2（识别不出，如跨度 > 2 八度或音级 > 7）
//! - `change`：相邻采样标签不同（含进入/离开 None）
//! - `aba`：A-B-A 短跳变（包括空标签），B 只占一个采样点（标签来回跳动）
//! - `blank_flicker`：A-None-A，中间单个采样点空白闪断

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use yinhe_core::YinModel;
use yinhe_editor_core::chord::indicator_text;
use yinhe_editor_core::document::TrackOverride;
use yinhe_types::NoteSource;

/// 单首曲目的分层选样目标（按文件体积分层）。
const LAYER_TARGETS: [(u64, u64, usize, &str); 4] = [
    (0, 100 * 1024, 36, "small"),
    (100 * 1024, 1024 * 1024, 28, "medium"),
    (1024 * 1024, 10 * 1024 * 1024, 12, "large"),
    (10 * 1024 * 1024, 50 * 1024 * 1024, 6, "huge"),
];

struct Args {
    dir: PathBuf,
    out: PathBuf,
    max_samples: usize,
    step_secs: f64,
    budget_secs: f64,
    max_mb: u64,
    raw: bool,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            dir: PathBuf::from("/Users/jieneng/Music/MIDIs"),
            out: PathBuf::from("/tmp/yhchord.tsv"),
            max_samples: 600,
            step_secs: 0.05,
            budget_secs: 100.0,
            max_mb: 50,
            raw: false,
        }
    }
}

fn parse_args() -> Args {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut value = || it.next();
        match flag.as_str() {
            "--raw" => args.raw = true,
            "--dir" => {
                if let Some(v) = value() {
                    args.dir = PathBuf::from(v);
                }
            }
            "--out" => {
                if let Some(v) = value() {
                    args.out = PathBuf::from(v);
                }
            }
            "--max-samples" => {
                if let Some(v) = value().and_then(|v| v.parse::<usize>().ok()) {
                    args.max_samples = v.max(8);
                }
            }
            "--step" => {
                if let Some(v) = value().and_then(|v| v.parse::<f64>().ok()) {
                    args.step_secs = v.max(0.01);
                }
            }
            "--budget-secs" => {
                if let Some(v) = value().and_then(|v| v.parse::<f64>().ok()) {
                    args.budget_secs = v.max(1.0);
                }
            }
            "--max-mb" => {
                if let Some(v) = value().and_then(|v| v.parse::<u64>().ok()) {
                    args.max_mb = v;
                }
            }
            "--help" | "-h" => {
                println!(
                    "chord_indicator_bench [--raw] [--dir DIR] [--out TSV] [--max-samples N] \
                     [--step SECS] [--budget-secs SECS] [--max-mb MB]"
                );
                std::process::exit(0);
            }
            other => eprintln!("忽略未知参数: {other}"),
        }
    }
    args
}

fn is_midi(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("mid" | "midi" | "kar")
    )
}

fn collect_files(root: &Path, out: &mut Vec<(PathBuf, u64)>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            let hidden = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with('.'));
            if !hidden {
                collect_files(&path, out);
            }
        } else if meta.is_file() && is_midi(&path) {
            out.push((path, meta.len()));
        }
    }
}

/// 只读首尾各 64 KB 做内容指纹：几百 MB 的文件也能快速去重。
fn fingerprint(path: &Path, len: u64) -> Option<(u64, u64)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    use std::hash::{Hash, Hasher};
    len.hash(&mut hasher);
    let chunk = 64 * 1024;
    let mut buf = vec![0u8; chunk];
    let head = f.read(&mut buf).ok()?;
    buf[..head].hash(&mut hasher);
    if len > chunk as u64 {
        f.seek(SeekFrom::Start(len.saturating_sub(chunk as u64)))
            .ok()?;
        let tail = f.read(&mut buf).ok()?;
        buf[..tail].hash(&mut hasher);
    }
    Some((len, hasher.finish()))
}

/// 分层内按体积排序后等距取点，保证大小分布均匀且结果可复现。
fn spread_pick<T>(items: &[T], count: usize) -> Vec<usize> {
    if items.is_empty() || count == 0 {
        return Vec::new();
    }
    let count = count.min(items.len());
    (0..count)
        .map(|i| i * (items.len() - 1) / count.max(1))
        .collect()
}

struct SongMetrics {
    path: String,
    bytes: u64,
    layer: &'static str,
    notes: u32,
    tracks: usize,
    duration_s: f64,
    samples: usize,
    single: usize,
    blank: usize,
    unrecog: usize,
    labeled: usize,
    changes: usize,
    aba: usize,
    blank_flicker: usize,
    returns_100ms: usize,
    blanks_100ms: usize,
    load_ms: f64,
    indicator_us: f64,
}

impl SongMetrics {
    fn ratio(&self, n: usize) -> f64 {
        if self.samples == 0 {
            0.0
        } else {
            n as f64 / self.samples as f64
        }
    }
}

/// 该 tick 是否落在编排剪切段（播放会跳过，不作为采样点）。
fn in_skip_range(model: &YinModel, tick: u32) -> bool {
    model
        .tempo_map
        .skip_ranges
        .iter()
        .any(|&(s, e)| tick >= s && tick < e)
}

fn sounding_key_count(model: &YinModel, tick: u32, conductor: Option<u16>) -> usize {
    let mut count = 0;
    for key in 0u8..128 {
        for note in model.key_notes_in_range(key, tick, tick.saturating_add(1)) {
            if note.velocity <= 1 {
                continue;
            }
            if note.start_tick > tick || tick >= note.end_tick {
                continue;
            }
            if Some(note.track) == conductor {
                continue;
            }
            count += 1;
            break;
        }
    }
    count
}

fn bench_song(path: &Path, bytes: u64, layer: &'static str, args: &Args) -> Option<SongMetrics> {
    let t_load = Instant::now();
    let model = yinhe_midi::parse_path(path).ok()?;
    let load_ms = t_load.elapsed().as_secs_f64() * 1000.0;
    if model.note_count == 0 || model.tick_length == 0 {
        return None;
    }
    let duration_s = model.tempo_map.tick_to_seconds(model.tick_length);
    if !(duration_s.is_finite() && duration_s > 0.5) {
        return None;
    }

    let n = model.tracks.len();
    let pr_visible = vec![true; n];
    let overrides = vec![
        TrackOverride {
            muted: false,
            soloed: false,
        };
        n
    ];
    let conductor = model.has_conductor_track().then_some(0u16);
    let main_track = Some(u16::from(conductor.is_some()));
    let thru_keys = HashMap::new();

    // 按播放时间均匀采样，受 max_samples 与 step 双重限制。
    let by_step = (duration_s / args.step_secs).ceil() as usize;
    let samples = by_step.min(args.max_samples).max(1);

    let mut actual = 0;
    let mut returns_100ms = 0;
    let mut blanks_100ms = 0;
    let mut preceding: Option<Option<String>> = None;
    let mut run_start = 0;
    let mut single = 0;
    let mut blank = 0;
    let mut unrecog = 0;
    let mut labeled = 0;
    let mut changes = 0;
    let mut aba = 0;
    let mut blank_flicker = 0;
    let mut indicator_ns = 0u128;

    let mut prev_label: Option<Option<String>> = None;
    let mut prev2_label: Option<Option<String>> = None;

    let mut readout = yinhe_editor_core::chord::ChordReadout::default();
    for i in 0..samples {
        // 分段采样保持固定时间间隔。不同段之间不比较标签。
        let bands = if by_step > samples { 3.min(samples) } else { 1 };
        let stride = samples.div_ceil(bands);
        let band = i / stride;
        if i % stride == 0 {
            preceding = None;
            readout.reset();
            prev_label = None;
            prev2_label = None;
        }
        let center = duration_s * (band as f64 + 0.5) / bands as f64;
        let offset = (i % stride) as f64 + 0.5 - stride as f64 * 0.5;
        let time = (center + offset * args.step_secs).max(0.);
        let tick = model.tempo_map.tick_at_time(time);
        let tick = tick.max(0.0) as u32;
        if in_skip_range(&model, tick) {
            preceding = None;
            readout.reset();
            prev_label = None;
            prev2_label = None;
            continue;
        }
        let t = Instant::now();
        let label = || {
            indicator_text(
                &thru_keys,
                true,
                Some(tick as f64),
                Some(&model),
                main_track,
                &pr_visible,
                &overrides,
                conductor,
            )
        };
        let label = if args.raw {
            label()
        } else {
            readout.sample(model.tempo_map.tick_to_seconds(tick as u64), label)
        };
        indicator_ns += t.elapsed().as_nanos();

        match &label {
            None => {
                let keys = sounding_key_count(&model, tick, conductor);
                match keys {
                    0 => blank += 1,
                    1 => single += 1,
                    _ => unrecog += 1,
                }
            }
            Some(_) => labeled += 1,
        }

        if let Some(prev) = &prev_label
            && prev.as_ref() != label.as_ref()
        {
            changes += 1;
            // 统计 A → B → A（B 持续不超过 100ms），包括空白与多帧短跳。
            if preceding.as_ref() == Some(&label)
                && (i - run_start) as f64 * args.step_secs <= 0.100_001
            {
                returns_100ms += 1;
                blanks_100ms += usize::from(prev.is_none());
            }
            preceding = Some(prev.clone());
            run_start = i;
        }
        if let (Some(a), Some(b)) = (&prev2_label, &prev_label)
            && a.as_ref() != b.as_ref()
            && b.as_ref() != label.as_ref()
            && a.as_ref() == label.as_ref()
        {
            aba += 1;
            if b.is_none() && a.is_some() {
                blank_flicker += 1;
            }
        }
        prev2_label = prev_label;
        prev_label = Some(label);
        actual += 1;
    }

    Some(SongMetrics {
        path: path.display().to_string(),
        bytes,
        layer,
        notes: model.note_count,
        tracks: n,
        duration_s,
        samples: actual,
        single,
        blank,
        unrecog,
        labeled,
        changes,
        aba,
        blank_flicker,
        returns_100ms,
        blanks_100ms,
        load_ms,
        indicator_us: indicator_ns as f64 / 1000.0,
    })
}

fn main() {
    let args = parse_args();
    let t_all = Instant::now();
    println!(
        "[chord-bench] dir={} out={} max_samples={} step={:.3}s max_mb={} budget={:.0}s",
        args.dir.display(),
        args.out.display(),
        args.max_samples,
        args.step_secs,
        args.max_mb,
        args.budget_secs
    );

    let mut files = Vec::new();
    collect_files(&args.dir, &mut files);
    files.sort();
    let raw = files.len();
    let cap = args.max_mb.saturating_mul(1024 * 1024);
    files.retain(|(_, len)| *len > 1024 && (*len <= cap || cap == 0));

    // 内容去重（同文件的多个拷贝只留第一份）。
    let mut seen = std::collections::HashSet::new();
    files.retain(|(path, len)| match fingerprint(path, *len) {
        Some(fp) => seen.insert(fp),
        None => false,
    });
    let unique = files.len();

    let mut rows: Vec<SongMetrics> = Vec::new();
    let mut attempted = 0usize;
    for (lo, hi, target, layer) in LAYER_TARGETS {
        let mut bucket: Vec<(PathBuf, u64)> = files
            .iter()
            .filter(|(_, len)| *len >= lo && *len < hi)
            .cloned()
            .collect();
        bucket.sort_by_key(|(p, len)| (*len, p.clone()));
        // 目标位点先按体积全跨度等距铺开，其余文件按体积顺延补缺。
        let mut picks = spread_pick(&bucket, target);
        let chosen: std::collections::HashSet<usize> = picks.iter().copied().collect();
        picks.extend((0..bucket.len()).filter(|i| !chosen.contains(i)));
        let mut got = 0usize;
        for idx in picks {
            if got >= target {
                break;
            }
            if t_all.elapsed().as_secs_f64() > args.budget_secs {
                eprintln!("[chord-bench] 预算用尽，提前结束选样");
                break;
            }
            let (path, bytes) = &bucket[idx];
            attempted += 1;
            let t = Instant::now();
            match bench_song(path, *bytes, layer, &args) {
                Some(row) => {
                    println!(
                        "[chord-bench] {:<6} {:>8.1}MB notes={:>9} samples={:>4} in {:.1}s",
                        layer,
                        *bytes as f64 / 1_048_576.0,
                        row.notes,
                        row.samples,
                        t.elapsed().as_secs_f64()
                    );
                    rows.push(row);
                    got += 1;
                }
                None => eprintln!(
                    "[chord-bench] 跳过 {}（解析失败/空曲目/时长不超过 0.5s）",
                    path.display()
                ),
            }
        }
        if got < target {
            eprintln!("[chord-bench] {layer} 层只取到 {got}/{target} 首");
        }
    }

    let mut out = String::from(
        "file\tlayer\tbytes\tnotes\ttracks\tduration_s\tsamples\tsingle\tsingle_ratio\t\
         blank\tblank_ratio\tunrecog\tlabeled\tlabel_ratio\tchanges\tchange_ratio\taba\t\
         aba_ratio\tblank_flicker\tload_ms\tindicator_ms\tus_per_sample\treturns_100ms\tblanks_100ms\n",
    );
    for r in &rows {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{:.2}\t{}\t{}\t{:.4}\t{}\t{:.4}\t{}\t{}\t{:.4}\t{}\t{:.4}\t{}\t{:.4}\t{}\t{:.1}\t{:.2}\t{:.1}\t{}\t{}\n",
            r.path,
            r.layer,
            r.bytes,
            r.notes,
            r.tracks,
            r.duration_s,
            r.samples,
            r.single,
            r.ratio(r.single),
            r.blank,
            r.ratio(r.blank),
            r.unrecog,
            r.labeled,
            r.ratio(r.labeled),
            r.changes,
            r.ratio(r.changes),
            r.aba,
            r.ratio(r.aba),
            r.blank_flicker,
            r.load_ms,
            r.indicator_us / 1000.0,
            if r.samples == 0 {
                0.0
            } else {
                r.indicator_us / r.samples as f64
            }, r.returns_100ms,r.blanks_100ms
        ));
    }
    if let Err(e) = std::fs::write(&args.out, out) {
        eprintln!("写入 {} 失败: {e}", args.out.display());
    }

    let songs = rows.len();
    let sum = |f: &dyn Fn(&SongMetrics) -> f64| rows.iter().map(f).sum::<f64>();
    let total_samples: f64 = sum(&|r| r.samples as f64);
    let total_duration: f64 = sum(&|r| r.duration_s);
    let total_notes: f64 = sum(&|r| r.notes as f64);
    let total_indicator_us: f64 = sum(&|r| r.indicator_us);
    let ideal_samples: f64 =
        sum(&|r| ((r.duration_s / args.step_secs).ceil()).min(args.max_samples as f64));
    let pct = |n: f64| {
        if total_samples > 0.0 {
            n / total_samples * 100.0
        } else {
            0.0
        }
    };

    println!("\n[chord-bench] 汇总");
    println!("  候选MIDI文件(去重后)  {} / 原始 {}", unique, raw);
    println!(
        "  参与曲目              {} 首（尝试 {}），合计 {:.1} 分钟播放、{} 音符",
        songs,
        attempted,
        total_duration / 60.0,
        total_notes as u64
    );
    println!(
        "  采样点                {:.0} / 理想 {:.0}（按播放时间采样覆盖率 {:.1}%）",
        total_samples,
        ideal_samples,
        if ideal_samples > 0.0 {
            total_samples / ideal_samples * 100.0
        } else {
            0.0
        }
    );
    println!(
        "  标签覆盖              {:.2}%（非 None）",
        pct(sum(&|r| r.labeled as f64))
    );
    println!(
        "  单音                  {:.2}%（None 且仅 1 个发声键）",
        pct(sum(&|r| r.single as f64))
    );
    println!(
        "  空白                  {:.2}%（None 且 0 个发声键）",
        pct(sum(&|r| r.blank as f64))
    );
    println!(
        "  识别不出              {:.2}%（None 但 ≥2 键）",
        pct(sum(&|r| r.unrecog as f64))
    );
    println!(
        "  标签变更率            {:.2}%（{} 次 / {:.0} 采样）",
        pct(sum(&|r| r.changes as f64)),
        sum(&|r| r.changes as f64),
        total_samples
    );
    println!(
        "  A-B-A 短跳变          {:.2}%（{} 次）",
        pct(sum(&|r| r.aba as f64)),
        sum(&|r| r.aba as f64)
    );
    println!(
        "  空白闪断 A-None-A     {:.2}%（{} 次）",
        pct(sum(&|r| r.blank_flicker as f64)),
        sum(&|r| r.blank_flicker as f64)
    );
    println!(
        "  指示器耗时            合计 {:.2}ms，均 {:.1}µs/采样",
        total_indicator_us / 1000.0,
        if total_samples > 0.0 {
            total_indicator_us / total_samples
        } else {
            0.0
        }
    );
    println!(
        "  总墙钟                {:.1}s（含解析）",
        t_all.elapsed().as_secs_f64()
    );
    println!("  逐曲 TSV              {}", args.out.display());
}
