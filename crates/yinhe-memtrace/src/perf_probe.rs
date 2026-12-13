//! Frame-time decomposition probe.
//!
//! Activate by setting env var `YIN_PERF=1`. Aggregates per-phase Durations
//! over a rolling window (default 60 frames ≈ 1 second at 60fps) and emits a
//! single `tracing::info!` line summarising the average.
//!
//! To keep the log readable during idle stretches, output is throttled:
//! - A summary is emitted at most once per `WINDOW` frames OR every
//!   `MAX_FLUSH_INTERVAL` of wall-clock time (whichever comes first), so even
//!   low-fps states still print eventually.
//! - If the new summary's total frame time differs from the previous emitted
//!   one by less than `QUIET_THRESHOLD_RATIO`, it is suppressed.
//! - A summary is always emitted when `static_rebuild_count` changes from 0
//!   to non-zero (or vice versa) so transitions are visible.

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const WINDOW: usize = 60;
const QUIET_THRESHOLD_RATIO: f64 = 0.05;
const MAX_FLUSH_INTERVAL: Duration = Duration::from_secs(2);
/// Always emit at least one summary every this many flushes, even if the
/// content looks unchanged. Prevents indefinite silence in steady state.
const FORCE_EMIT_EVERY_N_FLUSHES: u32 = 5;

#[derive(Default, Clone, Copy, Debug)]
pub struct FrameSample {
    pub input: Duration,
    pub prep_static: Duration,
    pub paint: Duration,
    pub misc: Duration,
    pub instance_count: usize,
    pub follow_mode: &'static str,
    /// Total notes in the loaded MIDI (0 if none).
    pub total_notes: u64,
    /// Current zoom: pixels per tick.
    pub ppt: f32,
    /// Visible tick window width = visible_ticks (end - start).
    pub visible_ticks: f64,
}

/// 播放累计欠载样本数（由 UI 每帧从 AudioHandle 采样写入）。
static AUDIO_UNDERRUNS: AtomicU64 = AtomicU64::new(0);

/// 记录当前累计欠载样本数（UI 每帧调用；仅在 YIN_PERF=1 时输出）。
pub fn set_audio_underruns(total: u64) {
    AUDIO_UNDERRUNS.store(total, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    static E: OnceLock<bool> = OnceLock::new();
    *E.get_or_init(|| {
        let on = std::env::var("YIN_PERF").as_deref() == Ok("1");
        if on {
            eprintln!("[yin_perf] enabled (YIN_PERF=1) — summaries every {WINDOW} frames or {}s, whichever first", MAX_FLUSH_INTERVAL.as_secs());
        }
        on
    })
}

/// 输入 → 提交 → 呈现 的单次延迟读数（窗口内聚合）。
#[derive(Default, Clone, Copy, Debug)]
struct LatencyStats {
    /// 输入帧采集 → 编辑/工程提交完成。
    input_to_commit_sum: Duration,
    input_to_commit_max: Duration,
    input_to_commit_n: u32,
    /// 提交完成 → 下一次 present 返回。
    commit_to_present_sum: Duration,
    commit_to_present_max: Duration,
    commit_to_present_n: u32,
    /// 输入帧采集 → 下一次 present 返回（= 上面两段之和）。
    input_to_present_sum: Duration,
    input_to_present_max: Duration,
    input_to_present_n: u32,
    /// `App::ui` 结束 → present 返回（egui 绘制 + wgpu 提交与呈现调用）。
    ui_end_to_present_sum: Duration,
    ui_end_to_present_max: Duration,
    ui_end_to_present_n: u32,
}

/// 正在等待提交或呈现的延迟事件。
struct LatencyEpisode {
    label: &'static str,
    input_at: Instant,
    commit_at: Option<Instant>,
    /// 提交后已过帧数；0 = 提交所在帧。仅用于诊断输出。
    frames_after_commit: u32,
}

struct Aggregator {
    samples: Vec<FrameSample>,
    last_flush_at: Option<Instant>,
    /// Wall-clock instant of first sample in current window (for real fps).
    window_started_at: Option<Instant>,
    /// Wall-clock instant of most recent sample (for gap measurement).
    last_sample_at: Option<Instant>,
    /// Largest wall-clock gap between two consecutive submitted samples
    /// in this window. Reveals "stall" frames where the main thread
    /// blocked between two render passes (e.g. waiting on vsync, audio
    /// callback contention, GPU present).
    max_gap_ms: f64,
    /// 整个进程运行期间的最大帧间隔（不随窗口重置）：用于回答
    /// “主线程最长阻塞了多久”，窗口值会漏掉加载/打开工程这类一次性卡顿。
    global_max_gap_ms: f64,
    /// 编辑提交（history push）耗时：窗口内 sum/max/count。
    commit_sum: Duration,
    commit_max: Duration,
    commit_count: u32,
    /// Sum of ui() total durations recorded via [`record_ui_total`].
    /// Captures everything inside `App::ui` (arrangement, automation
    /// panel, menus, status bar, background tasks) — not just the
    /// piano roll. Used to detect work happening outside the
    /// per-phase decomposition.
    ui_total_sum: Duration,
    ui_total_count: u32,
    /// Sum of arrange::show durations.
    arrange_total_sum: Duration,
    arrange_total_count: u32,
    /// Sum of piano_view::show durations (the closure passed to allocate_new_ui).
    piano_total_sum: Duration,
    piano_total_count: u32,
    last_emitted_total_ms: f64,
    quiet_flushes_in_row: u32,
    /// 当前帧开始时刻（`App::ui` 入口）。
    frame_start: Option<Instant>,
    /// 当前帧 `App::ui` 结束时刻。
    ui_end: Option<Instant>,
    /// 最近一个包含输入事件的帧开始时刻（编辑提交的输入基准）。
    last_input_frame_start: Option<Instant>,
    /// 最近一次 wgpu `present()` 返回时刻（由 tracing span 关闭回调写入）。
    last_present_at: Option<Instant>,
    /// 正在等待呈现的延迟事件。
    episode: Option<LatencyEpisode>,
    latency: LatencyStats,
}

impl Aggregator {
    fn new() -> Self {
        Self {
            samples: Vec::new(),
            last_flush_at: None,
            window_started_at: None,
            last_sample_at: None,
            max_gap_ms: 0.0,
            global_max_gap_ms: 0.0,
            commit_sum: Duration::ZERO,
            commit_max: Duration::ZERO,
            commit_count: 0,
            ui_total_sum: Duration::ZERO,
            ui_total_count: 0,
            arrange_total_sum: Duration::ZERO,
            arrange_total_count: 0,
            piano_total_sum: Duration::ZERO,
            piano_total_count: 0,
            last_emitted_total_ms: 0.0,
            quiet_flushes_in_row: 0,
            frame_start: None,
            ui_end: None,
            last_input_frame_start: None,
            last_present_at: None,
            episode: None,
            latency: LatencyStats::default(),
        }
    }
}

fn agg() -> &'static Mutex<Aggregator> {
    static A: OnceLock<Mutex<Aggregator>> = OnceLock::new();
    A.get_or_init(|| Mutex::new(Aggregator::new()))
}

/// Record the wall-clock duration of one full `App::ui` call. Cheap;
/// dropped silently if the mutex is busy.
pub fn record_ui_total(d: Duration) {
    if !enabled() {
        return;
    }
    if let Ok(mut a) = agg().try_lock() {
        a.ui_total_sum += d;
        a.ui_total_count += 1;
    }
}

/// Record the wall-clock duration of one full `arrange::show` call.
pub fn record_arrange_total(d: Duration) {
    if !enabled() {
        return;
    }
    if let Ok(mut a) = agg().try_lock() {
        a.arrange_total_sum += d;
        a.arrange_total_count += 1;
    }
}

/// Record the wall-clock duration of one full `piano_view::show` call.
pub fn record_piano_total(d: Duration) {
    if !enabled() {
        return;
    }
    if let Ok(mut a) = agg().try_lock() {
        a.piano_total_sum += d;
        a.piano_total_count += 1;
    }
}

/// Record one edit commit (`Document::push_undo` / history push) duration.
///
/// 与帧统计同窗口聚合；窗口重置时清零，flush 行输出 avg/max/count。
pub fn record_commit(d: Duration) {
    if !enabled() {
        return;
    }
    let now = Instant::now();
    if let Ok(mut a) = agg().try_lock() {
        a.commit_sum += d;
        a.commit_count += 1;
        if d > a.commit_max {
            a.commit_max = d;
        }
        // 编辑提交的输入基准：本帧有输入事件就用本帧采集时刻，
        // 否则退化为提交时刻（此时 input→commit 不计等待）。
        // 显式事件（如 load）优先，不被普通编辑抢占。
        if a.episode.as_ref().is_some_and(|e| e.label != "edit") {
            return;
        }
        if a.episode.is_none() {
            let input_at = a.last_input_frame_start.unwrap_or(now);
            a.episode = Some(LatencyEpisode {
                label: "edit",
                input_at,
                commit_at: Some(now),
                frames_after_commit: 0,
            });
            let d = now.saturating_duration_since(input_at);
            a.latency.input_to_commit_sum += d;
            a.latency.input_to_commit_max = a.latency.input_to_commit_max.max(d);
            a.latency.input_to_commit_n += 1;
        } else if a.episode.as_ref().is_some_and(|e| e.commit_at.is_none()) {
            let input_at = a.episode.as_ref().map_or(now, |e| e.input_at);
            if let Some(e) = a.episode.as_mut() {
                e.commit_at = Some(now);
            }
            let d = now.saturating_duration_since(input_at);
            a.latency.input_to_commit_sum += d;
            a.latency.input_to_commit_max = a.latency.input_to_commit_max.max(d);
            a.latency.input_to_commit_n += 1;
        }
    }
}

/// `App::ui` 入口：标记本帧开始，并记录本帧是否带输入事件。
///
/// 输入事件本身没有逐事件时间戳（eframe 只在 `prepare_raw_input` 写帧级
/// `time`），因此这里的基准是「事件被 egui 采集的那一帧的入口时刻」，
/// 不含 OS/窗口事件队列之前的等待。这个口径会写进输出字段名。
pub fn begin_frame(has_input_events: bool) {
    if !enabled() {
        return;
    }
    let now = Instant::now();
    if let Ok(mut a) = agg().try_lock() {
        a.frame_start = Some(now);
        a.ui_end = None;
        if has_input_events {
            a.last_input_frame_start = Some(now);
        }
        if let Some(e) = a.episode.as_mut()
            && e.commit_at.is_some()
        {
            e.frames_after_commit = e.frames_after_commit.saturating_add(1);
        }
    }
}

/// `App::ui` 结束：记录 UI 构建结束时刻，供 present 回调计算绘制耗时。
pub fn record_ui_end() {
    if !enabled() {
        return;
    }
    let now = Instant::now();
    if let Ok(mut a) = agg().try_lock() {
        a.ui_end = Some(now);
    }
}

/// 开始一次显式延迟事件（如打开工程）。提交点由 [`mark_commit`] 标记。
pub fn begin_episode(label: &'static str) {
    if !enabled() {
        return;
    }
    let now = Instant::now();
    if let Ok(mut a) = agg().try_lock() {
        a.episode = Some(LatencyEpisode {
            label,
            input_at: now,
            commit_at: None,
            frames_after_commit: 0,
        });
    }
}

/// 标记当前延迟事件的提交点（模型已进入工程）。
pub fn mark_commit() {
    if !enabled() {
        return;
    }
    let now = Instant::now();
    if let Ok(mut a) = agg().try_lock() {
        let Some(e) = a.episode.as_mut() else {
            return;
        };
        if e.commit_at.is_some() {
            return;
        }
        e.commit_at = Some(now);
        let d = now.saturating_duration_since(e.input_at);
        a.latency.input_to_commit_sum += d;
        a.latency.input_to_commit_max = a.latency.input_to_commit_max.max(d);
        a.latency.input_to_commit_n += 1;
    }
}

/// wgpu `present()` 返回：由 tracing 的 `present` span 关闭回调调用。
///
/// 这不是扫描输出（scan-out）时刻：egui-wgpu 在 `queue.present()` 返回后
/// 关闭 span，字段名因此用 `present` 而不是 `display`。
pub fn record_present() {
    if !enabled() {
        return;
    }
    let now = Instant::now();
    let Ok(mut a) = agg().try_lock() else {
        return;
    };
    a.last_present_at = Some(now);
    if let Some(ui_end) = a.ui_end.take() {
        let d = now.saturating_duration_since(ui_end);
        a.latency.ui_end_to_present_sum += d;
        a.latency.ui_end_to_present_max = a.latency.ui_end_to_present_max.max(d);
        a.latency.ui_end_to_present_n += 1;
    }
    let Some(e) = a.episode.take() else {
        return;
    };
    let Some(commit) = e.commit_at else {
        // 提交还没发生（例如后台仍在解析），保留事件等下一次呈现；
        // 超过 30 s 视为加载失败/取消，丢弃以免挡住后续编辑样本。
        if e.input_at.elapsed() < Duration::from_secs(30) {
            a.episode = Some(e);
        }
        return;
    };
    let c2p = now.saturating_duration_since(commit);
    let i2p = now.saturating_duration_since(e.input_at);
    a.latency.commit_to_present_sum += c2p;
    a.latency.commit_to_present_max = a.latency.commit_to_present_max.max(c2p);
    a.latency.commit_to_present_n += 1;
    a.latency.input_to_present_sum += i2p;
    a.latency.input_to_present_max = a.latency.input_to_present_max.max(i2p);
    a.latency.input_to_present_n += 1;
    if e.label != "edit" || std::env::var("YIN_PERF_LATENCY").as_deref() == Ok("1") {
        eprintln!(
            "[yin_perf_latency] op={} input_to_commit={:.2}ms commit_to_present={:.2}ms input_to_present={:.2}ms frames_after_commit={}",
            e.label,
            commit.saturating_duration_since(e.input_at).as_secs_f64() * 1000.0,
            c2p.as_secs_f64() * 1000.0,
            i2p.as_secs_f64() * 1000.0,
            e.frames_after_commit,
        );
    }
}

/// Submit a per-frame sample. Cheap: amortised O(1), holds Mutex briefly.
pub fn submit(sample: FrameSample) {
    if !enabled() {
        return;
    }
    static SUBMITTED: AtomicU64 = AtomicU64::new(0);
    static DROPPED: AtomicU64 = AtomicU64::new(0);
    static LAST_HEARTBEAT: OnceLock<Mutex<Instant>> = OnceLock::new();

    let sub = SUBMITTED.fetch_add(1, Ordering::Relaxed) + 1;

    let Ok(mut a) = agg().try_lock() else {
        DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    };
    a.samples.push(sample);
    if a.window_started_at.is_none() {
        a.window_started_at = Some(Instant::now());
    }

    let now = Instant::now();
    // Wall-clock gap from previous submitted sample. Captures stalls
    // (vsync, audio contention, GPU present blocking) that don't appear
    // in any per-phase CPU timing.
    if let Some(prev) = a.last_sample_at {
        let gap_ms = now.duration_since(prev).as_secs_f64() * 1000.0;
        if gap_ms > a.max_gap_ms {
            a.max_gap_ms = gap_ms;
        }
        if gap_ms > a.global_max_gap_ms {
            a.global_max_gap_ms = gap_ms;
        }
    }
    a.last_sample_at = Some(now);
    // Heartbeat: every 2s tell stderr how many samples landed, so we know
    // submit() is actually being called even if flush is somehow gated.
    {
        let hb = LAST_HEARTBEAT.get_or_init(|| Mutex::new(now));
        if let Ok(mut last) = hb.try_lock()
            && now.duration_since(*last) >= Duration::from_secs(2)
        {
            *last = now;
            eprintln!(
                "[yin_perf] heartbeat: submitted={sub} dropped={} buffered={}",
                DROPPED.load(Ordering::Relaxed),
                a.samples.len()
            );
        }
    }

    let should_flush_count = a.samples.len() >= WINDOW;
    let should_flush_time = match a.last_flush_at {
        Some(t) => now.duration_since(t) >= MAX_FLUSH_INTERVAL,
        None => false,
    };
    if a.last_flush_at.is_none() {
        a.last_flush_at = Some(now);
    }
    if should_flush_count || (should_flush_time && !a.samples.is_empty()) {
        flush(&mut a);
        a.last_flush_at = Some(now);
    }
}

fn flush(a: &mut Aggregator) {
    let n = a.samples.len();
    if n == 0 {
        return;
    }
    let window_elapsed = a
        .window_started_at
        .map(|t| t.elapsed())
        .unwrap_or(Duration::ZERO);
    a.window_started_at = None;
    let max_gap_ms = a.max_gap_ms;
    let global_max_gap_ms = a.global_max_gap_ms;
    a.max_gap_ms = 0.0;
    a.last_sample_at = None;
    let commit_avg_ms = if a.commit_count > 0 {
        a.commit_sum.as_secs_f64() * 1000.0 / f64::from(a.commit_count)
    } else {
        0.0
    };
    let commit_max_ms = a.commit_max.as_secs_f64() * 1000.0;
    let commit_count = a.commit_count;
    a.commit_sum = Duration::ZERO;
    a.commit_max = Duration::ZERO;
    a.commit_count = 0;
    let ui_total_ms = if a.ui_total_count > 0 {
        a.ui_total_sum.as_secs_f64() * 1000.0 / a.ui_total_count as f64
    } else {
        0.0
    };
    a.ui_total_sum = Duration::ZERO;
    a.ui_total_count = 0;
    let arrange_total_ms = if a.arrange_total_count > 0 {
        a.arrange_total_sum.as_secs_f64() * 1000.0 / a.arrange_total_count as f64
    } else {
        0.0
    };
    a.arrange_total_sum = Duration::ZERO;
    a.arrange_total_count = 0;
    let piano_total_ms = if a.piano_total_count > 0 {
        a.piano_total_sum.as_secs_f64() * 1000.0 / a.piano_total_count as f64
    } else {
        0.0
    };
    a.piano_total_sum = Duration::ZERO;
    a.piano_total_count = 0;
    let lat = a.latency;
    a.latency = LatencyStats::default();

    let mut sum_input = Duration::ZERO;
    let mut sum_ps = Duration::ZERO;
    let mut sum_pt = Duration::ZERO;
    let mut sum_mi = Duration::ZERO;
    let mut max_inst = 0usize;
    let mut follow = "";
    let mut total_notes = 0u64;
    let mut ppt = 0.0f32;
    let mut max_visible_ticks = 0.0f64;

    for s in &a.samples {
        sum_input += s.input;
        sum_ps += s.prep_static;
        sum_pt += s.paint;
        sum_mi += s.misc;
        max_inst = max_inst.max(s.instance_count);
        follow = s.follow_mode;
        total_notes = total_notes.max(s.total_notes);
        ppt = s.ppt;
        if s.visible_ticks > max_visible_ticks {
            max_visible_ticks = s.visible_ticks;
        }
    }

    let nf = n as f64;
    let to_ms = |d: Duration| d.as_secs_f64() * 1000.0 / nf;
    let input = to_ms(sum_input);
    let ps = to_ms(sum_ps);
    let pt = to_ms(sum_pt);
    let mi = to_ms(sum_mi);
    let total = input + ps + pt + mi;
    let cpu_fps = if total > 0.0 { 1000.0 / total } else { 0.0 };
    let wall_secs = window_elapsed.as_secs_f64();
    let real_fps = if wall_secs > 0.0 { nf / wall_secs } else { 0.0 };

    let total_delta = (total - a.last_emitted_total_ms).abs();
    let total_ref = a.last_emitted_total_ms.max(0.001);
    let quiet = total_delta / total_ref < QUIET_THRESHOLD_RATIO;

    let force = a.quiet_flushes_in_row >= FORCE_EMIT_EVERY_N_FLUSHES;

    if !quiet || force {
        let underruns = AUDIO_UNDERRUNS.load(Ordering::Relaxed);
        let avg = |sum: Duration, n: u32| {
            if n > 0 {
                sum.as_secs_f64() * 1000.0 / f64::from(n)
            } else {
                0.0
            }
        };
        let line = format!(
            "[yin_perf] frames={n} real_fps={real_fps:.1} cpu_fps={cpu_fps:.0} \
             cpu/frame={total:.2}ms ui_total={ui_total_ms:.2}ms arrange={arrange_total_ms:.2}ms piano={piano_total_ms:.2}ms wall={wall_secs:.2}s gap_max={max_gap_ms:.1}ms gap_global={global_max_gap_ms:.1}ms commit_avg={commit_avg_ms:.2}ms commit_max={commit_max_ms:.2}ms commit_n={commit_count} | input={input:.2} \
             prep_static={ps:.2} \
             | paint={pt:.2} misc={mi:.2} \
             | i2c_avg={:.2}ms i2c_max={:.2}ms i2c_n={} c2p_avg={:.2}ms c2p_max={:.2}ms c2p_n={} i2p_avg={:.2}ms i2p_max={:.2}ms i2p_n={} ui2p_avg={:.2}ms ui2p_max={:.2}ms \
             | inst_max={max_inst} notes={total_notes} ppt={ppt:.4} \
             vis_ticks={max_visible_ticks:.0} follow={follow} underruns={underruns}",
            avg(lat.input_to_commit_sum, lat.input_to_commit_n),
            lat.input_to_commit_max.as_secs_f64() * 1000.0,
            lat.input_to_commit_n,
            avg(lat.commit_to_present_sum, lat.commit_to_present_n),
            lat.commit_to_present_max.as_secs_f64() * 1000.0,
            lat.commit_to_present_n,
            avg(lat.input_to_present_sum, lat.input_to_present_n),
            lat.input_to_present_max.as_secs_f64() * 1000.0,
            lat.input_to_present_n,
            avg(lat.ui_end_to_present_sum, lat.ui_end_to_present_n),
            lat.ui_end_to_present_max.as_secs_f64() * 1000.0,
        );
        let line = line.replace(
            "underruns={}",
            &format!("underruns={}", AUDIO_UNDERRUNS.load(Ordering::Relaxed)),
        );
        eprintln!("{line}");
        tracing::info!(target: "yin_perf", "{line}");
        a.last_emitted_total_ms = total;
        a.quiet_flushes_in_row = 0;
    } else {
        a.quiet_flushes_in_row += 1;
    }

    a.samples.clear();
}
