//! C 工单：无头离线 WAV 渲染（不依赖音频输出设备）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use hound::{SampleFormat, WavSpec, WavWriter};
use serde_json::{Value, json};
use yinhe_core::YinModel;
use yinhe_synth::{ControlEvent, CpuSynth, SynthEvent};
use yinhe_types::Interpolation;
use yinhe_types::automation::{MidiBinding, builtin_param};

use crate::args::{OptionDef, ParsedArgs, parse_u32_arg, parse_u64_str};
use crate::error::{CliError, CliResult};
use crate::source::LoadedProject;
use crate::util;

const BLOCK_FRAMES: usize = 4096;

fn temp_beside(output: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = output
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "out.wav".to_string());
    parent.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

pub fn tick_to_sample(tick: u32, model: &YinModel, sample_rate: u32) -> u64 {
    let tm = &model.tempo_map;
    let segments = &tm.tempo_segments;
    if segments.is_empty() {
        return (tm.tick_to_seconds(u64::from(tick)) * f64::from(sample_rate)) as u64;
    }
    let idx = match segments.binary_search_by_key(&tick, |s| s.start_tick) {
        Ok(i) => i,
        Err(i) => i.saturating_sub(1),
    };
    let seg = &segments[idx];
    let secs = seg.start_time
        + yinhe_core::ticks_to_seconds(
            u64::from(tick.saturating_sub(seg.start_tick)),
            tm.ticks_per_beat,
            seg.micros_per_quarter,
        );
    (secs.max(0.0) * f64::from(sample_rate)) as u64
}

#[derive(Clone, Copy)]
enum BitDepth {
    Bit16,
    Bit24,
    Bit32Float,
}

impl BitDepth {
    fn parse(v: &str) -> CliResult<Self> {
        match v.trim().to_ascii_lowercase().as_str() {
            "16" | "i16" | "pcm16" | "pcm_s16le" => Ok(Self::Bit16),
            "24" | "i24" | "pcm24" | "pcm_s24le" => Ok(Self::Bit24),
            "32f" | "f32" | "32float" | "float" | "pcm_f32le" => Ok(Self::Bit32Float),
            _ => Err(CliError::argument(format!(
                "不支持的位深: {v}（可用: 16, 24, 32f）"
            ))),
        }
    }

    fn spec_value(self) -> (&'static str, u16, SampleFormat) {
        match self {
            Self::Bit16 => ("16", 16, SampleFormat::Int),
            Self::Bit24 => ("24", 24, SampleFormat::Int),
            Self::Bit32Float => ("32f", 32, SampleFormat::Float),
        }
    }
}

struct BuiltEvents {
    events: Vec<SynthEvent>,
    note_events: u64,
    control_events: u64,
    skipped_unsupported_lane_events: u64,
    unsupported_lane_targets: Vec<String>,
    max_note_channel: u8,
    active_channels: Vec<u8>,
    notes_considered: u64,
    notes_rendered: u64,
}

struct Pending {
    sample: u64,
    priority: u8,
    order: u64,
    event: SynthEvent,
}

#[allow(clippy::too_many_arguments)]
fn push_control(
    pending: &mut Vec<Pending>,
    order: &mut u64,
    sample: u64,
    channel: u8,
    event: ControlEvent,
    priority: u8,
) {
    pending.push(Pending {
        sample,
        priority,
        order: *order,
        event: SynthEvent::Control {
            sample,
            channel,
            event,
        },
    });
    *order += 1;
}

#[allow(clippy::too_many_arguments)]
fn emit_target_events(
    pending: &mut Vec<Pending>,
    order: &mut u64,
    model: &YinModel,
    sample_rate: u32,
    tick: u32,
    channel: u8,
    target: &yinhe_types::AutomationTarget,
    value: f32,
    unsupported: &mut u64,
    unsupported_targets: &mut Vec<String>,
) {
    let sample = tick_to_sample(tick, model, sample_rate);
    match target {
        yinhe_types::AutomationTarget::CC { controller } => {
            push_control(
                pending,
                order,
                sample,
                channel,
                ControlEvent::Raw(*controller, (value.clamp(0.0, 1.0) * 127.0).round()),
                0,
            );
        }
        yinhe_types::AutomationTarget::PitchBend => {
            let raw = (value.clamp(0.0, 1.0) * 16383.0).round();
            push_control(
                pending,
                order,
                sample,
                channel,
                ControlEvent::PitchBend((raw - 8192.0) / 8192.0),
                1,
            );
        }
        yinhe_types::AutomationTarget::Rpn { parameter } => {
            let (ccs, n) = yinhe_types::automation::rpn_cc_sequence(*parameter, value, false, true);
            for &(cc, val) in &ccs[..n] {
                push_control(
                    pending,
                    order,
                    sample,
                    channel,
                    ControlEvent::Raw(cc, f32::from(val)),
                    0,
                );
            }
        }
        yinhe_types::AutomationTarget::Nrpn { parameter } => {
            let (ccs, n) = yinhe_types::automation::rpn_cc_sequence(*parameter, value, true, true);
            for &(cc, val) in &ccs[..n] {
                push_control(
                    pending,
                    order,
                    sample,
                    channel,
                    ControlEvent::Raw(cc, f32::from(val)),
                    0,
                );
            }
        }
        yinhe_types::AutomationTarget::Param { device, id, .. } => {
            let Some(info) = builtin_param(device, *id) else {
                *unsupported += 1;
                let t = format!("Param {:?}", device);
                if !unsupported_targets.contains(&t) {
                    unsupported_targets.push(t);
                }
                return;
            };
            match info.midi {
                MidiBinding::Cc(cc) => push_control(
                    pending,
                    order,
                    sample,
                    channel,
                    ControlEvent::Raw(cc, (value.clamp(0.0, 1.0) * 127.0).round()),
                    0,
                ),
                MidiBinding::PitchBend => {
                    let raw = (value.clamp(0.0, 1.0) * 16383.0).round();
                    push_control(
                        pending,
                        order,
                        sample,
                        channel,
                        ControlEvent::PitchBend((raw - 8192.0) / 8192.0),
                        1,
                    );
                }
                MidiBinding::Rpn(parameter) => {
                    let (ccs, n) =
                        yinhe_types::automation::rpn_cc_sequence(parameter, value, false, true);
                    for &(cc, val) in &ccs[..n] {
                        push_control(
                            pending,
                            order,
                            sample,
                            channel,
                            ControlEvent::Raw(cc, f32::from(val)),
                            0,
                        );
                    }
                }
            }
        }
        yinhe_types::AutomationTarget::Tempo => {}
        other => {
            *unsupported += 1;
            let t = format!("{other:?}");
            if !unsupported_targets.contains(&t) {
                unsupported_targets.push(t);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_events(
    model: &YinModel,
    playable_mask: &[bool],
    sample_rate: u32,
    to_tick: u32,
    ignore_velocity: u8,
    automation_density: u32,
) -> BuiltEvents {
    let density = automation_density.max(1);
    let mut pending: Vec<Pending> = Vec::new();
    let mut order = 0u64;
    let mut unsupported = 0u64;
    let mut unsupported_targets = Vec::new();

    // 1) 鼓通道模式声明：GM 默认 + 通道默认乐器 + 轨内 Bank Select 声明。
    let mut declarations: Vec<(u8, bool)> = Vec::new();
    for port in 0..16u16 {
        let ch = (port * 16 + 9) as u8;
        declarations.push((ch, true));
    }
    for (ch, inst) in model.channel_instruments.iter().enumerate() {
        if let Some(inst) = inst
            && ch < 256
        {
            declarations.push((ch as u8, inst.is_drum));
        }
    }
    for track in &model.tracks {
        if track.kind != yinhe_core::TrackKind::Midi {
            continue;
        }
        let ch = track.global_channel();
        if let Some(lane) = track.automation_lanes.iter().find(|l| {
            matches!(
                l.target,
                yinhe_types::AutomationTarget::CC { controller: 0 }
            )
        }) {
            for ev in &lane.events {
                declarations.push((ch, util::raw_cc_value(ev.value) >= 120));
            }
        }
        for pc in &track.program_change {
            if pc.bank_msb != 0xFF {
                declarations.push((ch, pc.bank_msb >= 120));
            }
        }
    }
    for (ch, is_drum) in declarations {
        push_control(
            &mut pending,
            &mut order,
            0,
            ch,
            ControlEvent::PercussionMode(is_drum),
            0,
        );
    }

    // 2) 通道级默认乐器（tick 0），与播放事件流一致。
    for (ch, inst) in model.channel_instruments.iter().enumerate() {
        let Some(inst) = inst else { continue };
        if ch >= 256 {
            continue;
        }
        let ch = ch as u8;
        // 鼓通道不下发真实 bank；PercussionMode 已声明。
        if !inst.is_drum {
            if inst.bank_msb != 0xFF {
                push_control(
                    &mut pending,
                    &mut order,
                    0,
                    ch,
                    ControlEvent::Raw(0, f32::from(inst.bank_msb)),
                    0,
                );
            }
            if inst.bank_lsb != 0xFF {
                push_control(
                    &mut pending,
                    &mut order,
                    0,
                    ch,
                    ControlEvent::Raw(32, f32::from(inst.bank_lsb)),
                    0,
                );
            }
        }
        push_control(
            &mut pending,
            &mut order,
            0,
            ch,
            ControlEvent::ProgramChange(inst.program),
            0,
        );
    }

    let mut active_channels: Vec<u8> = Vec::new();
    let mut max_note_channel: u8 = 0;
    let mut note_events = 0u64;
    let mut control_events = 0u64;
    let mut notes_considered = 0u64;
    let mut notes_rendered = 0u64;

    // 3) 轨道自动化 + Program Change
    for (track_idx, track) in model.tracks.iter().enumerate() {
        if !playable_mask.get(track_idx).copied().unwrap_or(false) {
            continue;
        }
        if track.kind != yinhe_core::TrackKind::Midi {
            continue;
        }
        let ch = track.global_channel();
        if !active_channels.contains(&ch) {
            active_channels.push(ch);
        }
        for lane in &track.automation_lanes {
            let n = lane.events.len();
            for (i, ev) in lane.events.iter().enumerate() {
                if ev.tick < to_tick {
                    emit_target_events(
                        &mut pending,
                        &mut order,
                        model,
                        sample_rate,
                        ev.tick,
                        ch,
                        &lane.target,
                        ev.value,
                        &mut unsupported,
                        &mut unsupported_targets,
                    );
                    control_events += 1;
                }
                if i + 1 < n
                    && !matches!(ev.shape, yinhe_types::SegmentShape::Step)
                    && (ev.tick < to_tick || n > 0)
                {
                    let next = &lane.events[i + 1];
                    let mut t = ev.tick.saturating_add(density);
                    while t < next.tick && t < to_tick {
                        let span = (next.tick - ev.tick) as f32;
                        let frac = (t - ev.tick) as f32 / span;
                        let f = ev.shape.interpolate(frac.clamp(0.0, 1.0));
                        let v = ev.value + (next.value - ev.value) * f;
                        emit_target_events(
                            &mut pending,
                            &mut order,
                            model,
                            sample_rate,
                            t,
                            ch,
                            &lane.target,
                            v,
                            &mut unsupported,
                            &mut unsupported_targets,
                        );
                        control_events += 1;
                        t = t.saturating_add(density);
                    }
                }
            }
        }
        for pc in &track.program_change {
            if pc.tick >= to_tick {
                continue;
            }
            let sample = tick_to_sample(pc.tick, model, sample_rate);
            if pc.bank_msb != 0xFF {
                push_control(
                    &mut pending,
                    &mut order,
                    sample,
                    ch,
                    ControlEvent::Raw(0, f32::from(pc.bank_msb)),
                    0,
                );
                control_events += 1;
            }
            if pc.bank_lsb != 0xFF {
                push_control(
                    &mut pending,
                    &mut order,
                    sample,
                    ch,
                    ControlEvent::Raw(32, f32::from(pc.bank_lsb)),
                    0,
                );
                control_events += 1;
            }
            push_control(
                &mut pending,
                &mut order,
                sample,
                ch,
                ControlEvent::ProgramChange(pc.program),
                0,
            );
            control_events += 1;
        }
    }

    // 4) 音符事件
    for (key, bucket) in model.notes.iter().enumerate() {
        for n in bucket.iter() {
            if n.start_tick >= to_tick {
                continue;
            }
            let track_idx = n.track as usize;
            if track_idx >= model.tracks.len()
                || !playable_mask.get(track_idx).copied().unwrap_or(false)
            {
                continue;
            }
            let Some(track) = model.tracks.get(track_idx) else {
                continue;
            };
            if track.kind != yinhe_core::TrackKind::Midi {
                continue;
            }
            notes_considered += 1;
            if n.velocity <= ignore_velocity {
                continue;
            }
            let Some(end_tick) = model.tempo_map.playable_note_end(n.start_tick, n.end_tick) else {
                continue;
            };
            let ch = track.global_channel();
            if !active_channels.contains(&ch) {
                active_channels.push(ch);
            }
            max_note_channel = max_note_channel.max(ch);
            let start_sample = tick_to_sample(n.start_tick, model, sample_rate);
            let end_sample = tick_to_sample(end_tick, model, sample_rate).max(start_sample + 1);
            pending.push(Pending {
                sample: start_sample,
                priority: 2,
                order,
                event: SynthEvent::NoteOn {
                    sample: start_sample,
                    channel: ch,
                    key: key as u8,
                    velocity: n.velocity,
                    end_sample,
                    track: track_idx as u16,
                },
            });
            order += 1;
            note_events += 1;
            notes_rendered += 1;
        }
    }

    pending.sort_by_key(|p| (p.sample, p.priority, p.order));
    let events = pending.into_iter().map(|p| p.event).collect();
    BuiltEvents {
        events,
        note_events,
        control_events,
        skipped_unsupported_lane_events: unsupported,
        unsupported_lane_targets: unsupported_targets,
        max_note_channel,
        active_channels,
        notes_considered,
        notes_rendered,
    }
}

struct RenderOptions {
    from: Option<u32>,
    to: Option<u32>,
    output: PathBuf,
    soundfonts: Vec<String>,
    sample_rate: u32,
    bit_depth: BitDepth,
    max_voices: usize,
    key_voice_limit: Option<usize>,
    ignore_velocity: u8,
    tail_ms: u64,
    automation_density: u32,
    interpolation: Interpolation,
    include_muted: bool,
}

pub fn run_render(tokens: &[String]) -> CliResult<Value> {
    let schema = [
        OptionDef::value("output", &["-o"]),
        OptionDef::value("soundfont", &["-s", "-f"]),
        OptionDef::value("from", &[]),
        OptionDef::value("to", &[]),
        OptionDef::value("sample-rate", &[]),
        OptionDef::value("bit-depth", &[]),
        OptionDef::value("max-voices", &[]),
        OptionDef::value("key-voice-limit", &[]),
        OptionDef::value("ignore-velocity", &[]),
        OptionDef::value("tail-ms", &[]),
        OptionDef::value("automation-density", &[]),
        OptionDef::value("interpolation", &[]),
        OptionDef::value("encoding", &[]),
        OptionDef::flag("include-muted", &[]),
        OptionDef::flag("help", &["-h"]),
    ];
    let args = ParsedArgs::parse(tokens, &schema)?;
    if args.flag("help") {
        return Ok(
            json!({ "usage": "yinhe-cli render <song.mid|song.yin> --soundfont <sf2|sfz> -o <out.wav> [--from TICK] [--to TICK] [--tail-ms 2000] [--sample-rate 48000] [--bit-depth 16|24|32f] [--max-voices N] [--key-voice-limit N] [--ignore-velocity 1] [--automation-density 1] [--interpolation linear|nearest|cubic] [--include-muted]" }),
        );
    }
    args.expect_positional_count(1)?;
    let input = Path::new(args.require_positional(0, "input")?);
    let output = Path::new(
        args.get("output")
            .ok_or_else(|| CliError::argument("render 需要 -o <output.wav>"))?,
    );
    let from = match args.get("from") {
        Some(v) => Some(parse_u32_arg("from", v)?),
        None => None,
    };
    let to = match args.get("to") {
        Some(v) => Some(parse_u32_arg("to", v)?),
        None => None,
    };
    let sample_rate = match args.get("sample-rate") {
        Some(v) => parse_u32_arg("sample-rate", v)?,
        None => 48_000,
    };
    if !(8_000..=192_000).contains(&sample_rate) {
        return Err(CliError::argument("--sample-rate 必须在 8000..=192000"));
    }
    let bit_depth = match args.get("bit-depth") {
        Some(v) => BitDepth::parse(v)?,
        None => BitDepth::Bit16,
    };
    let max_voices = match args.get("max-voices") {
        Some(v) => {
            let n = parse_u64_str("max-voices", v)?;
            if n == 0 {
                return Err(CliError::argument("--max-voices 必须大于 0"));
            }
            usize::try_from(n).unwrap_or(usize::MAX)
        }
        None => yinhe_types::DEFAULT_MAX_VOICES,
    };
    let key_voice_limit = match args.get("key-voice-limit") {
        Some(v) => {
            if v == "unlimited" || v == "none" {
                None
            } else {
                let n = parse_u64_str("key-voice-limit", v)?;
                if n == 0 {
                    return Err(CliError::argument(
                        "--key-voice-limit 必须大于 0 或 unlimited",
                    ));
                }
                Some(usize::try_from(n).unwrap_or(usize::MAX))
            }
        }
        None => Some(yinhe_types::DEFAULT_KEY_VOICE_LIMIT),
    };
    let ignore_velocity = match args.get("ignore-velocity") {
        Some(v) => {
            let n = parse_u64_str("ignore-velocity", v)?;
            let n =
                u8::try_from(n).map_err(|_| CliError::argument("--ignore-velocity 超出 0..127"))?;
            if n > 127 {
                return Err(CliError::argument("--ignore-velocity 超出 0..127"));
            }
            n
        }
        None => 1,
    };
    let tail_ms = match args.get("tail-ms") {
        Some(v) => parse_u64_str("tail-ms", v)?,
        None => 2_000,
    };
    let automation_density = match args.get("automation-density") {
        Some(v) => {
            let n = parse_u32_arg("automation-density", v)?;
            if n == 0 {
                return Err(CliError::argument("--automation-density 必须大于 0"));
            }
            n
        }
        None => 1,
    };
    let interpolation = match args.get("interpolation").unwrap_or("linear") {
        "nearest" => Interpolation::Nearest,
        "linear" => Interpolation::Linear,
        "cubic" => Interpolation::Cubic,
        other => {
            return Err(CliError::argument(format!(
                "--interpolation 只支持 nearest/linear/cubic: {other}"
            )));
        }
    };
    let encoding = match args.get("encoding") {
        Some(v) => util::parse_encoding(v)?,
        None => yinhe_midi::MidiImportEncoding::Utf8,
    };
    let opts = RenderOptions {
        from,
        to,
        output: output.to_path_buf(),
        soundfonts: args.all("soundfont"),
        sample_rate,
        bit_depth,
        max_voices,
        key_voice_limit,
        ignore_velocity,
        tail_ms,
        automation_density,
        interpolation,
        include_muted: args.flag("include-muted"),
    };
    util::ensure_new_output(output, Some(input))?;
    render_impl(input, encoding, &opts)
}

fn soundfont_kind(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("sf2") => "sf2",
        Some("sfz") => "sfz",
        _ => "unknown",
    }
}

fn resolve_sf_path(raw: &str, project_dir: Option<&Path>) -> Option<PathBuf> {
    let p = Path::new(raw);
    if p.exists() {
        return Some(p.to_path_buf());
    }
    if p.is_relative()
        && let Some(dir) = project_dir
    {
        let joined = dir.join(p);
        if joined.exists() {
            return Some(joined);
        }
    }
    None
}

fn render_impl(
    input: &Path,
    encoding: yinhe_midi::MidiImportEncoding,
    opts: &RenderOptions,
) -> CliResult<Value> {
    let load_start = std::time::Instant::now();
    let loaded = LoadedProject::load(input, encoding)?;
    let load_ms = load_start.elapsed().as_secs_f64() * 1000.0;
    let model = &loaded.model;
    let end_tick_default = util::content_end_tick(model);
    let from_tick = opts.from.unwrap_or(0);
    let to_tick = opts.to.unwrap_or(end_tick_default);
    if from_tick >= to_tick {
        return Err(CliError::argument_with(
            format!("无效渲染区间: from={from_tick} 必须小于 to={to_tick}"),
            json!({ "kind": "invalid_range", "from": from_tick, "to": to_tick }),
        ));
    }

    // 可播放轨筛选：默认遵守 mute/solo（与桌面播放一致）；--include-muted 可关闭。
    let mut playable_mask = vec![false; model.tracks.len()];
    if opts.include_muted {
        for (i, t) in model.tracks.iter().enumerate() {
            playable_mask[i] = t.kind == yinhe_core::TrackKind::Midi;
        }
    } else {
        let any_solo = model
            .tracks
            .iter()
            .any(|t| t.kind == yinhe_core::TrackKind::Midi && t.soloed);
        for (i, t) in model.tracks.iter().enumerate() {
            playable_mask[i] =
                t.kind == yinhe_core::TrackKind::Midi && if any_solo { t.soloed } else { !t.muted };
        }
    }

    let built = build_events(
        model,
        &playable_mask,
        opts.sample_rate,
        to_tick,
        opts.ignore_velocity,
        opts.automation_density,
    );

    // 活跃通道 = 有轨道音符/控制事件的 MIDI 通道 + 已加载通道默认乐器的通道
    let mut active_channels = built.active_channels.clone();
    active_channels.sort_unstable();
    active_channels.dedup();
    if active_channels.is_empty() {
        for (i, t) in model.tracks.iter().enumerate() {
            if playable_mask.get(i).copied().unwrap_or(false)
                && t.kind == yinhe_core::TrackKind::Midi
            {
                active_channels.push(t.global_channel());
            }
        }
        active_channels.sort_unstable();
        active_channels.dedup();
    }

    // 解析音色库配置：显式 --soundfont 覆盖优先；否则使用工程自带配置。
    let project_dir = input.parent();
    let mut sf_by_channel: BTreeMap<u8, Vec<PathBuf>> = BTreeMap::new();
    let mut sf_missing: Vec<Value> = Vec::new();
    let sf_source;
    if !opts.soundfonts.is_empty() {
        sf_source = "explicit_override";
        let mut resolved = Vec::new();
        for raw in &opts.soundfonts {
            match resolve_sf_path(raw, project_dir) {
                Some(p) => resolved.push(p),
                None => sf_missing.push(json!({
                    "kind": "soundfont",
                    "path": raw,
                    "reason": "explicit --soundfont 文件不存在",
                })),
            }
        }
        if sf_missing.is_empty() {
            for ch in &active_channels {
                sf_by_channel.insert(*ch, resolved.clone());
            }
        }
    } else if !loaded.sf.overrides.is_empty() {
        sf_source = "project_soundfont_overrides";
        for ch in &active_channels {
            let entry = loaded.sf.overrides.iter().find(|o| o.channel == *ch);
            let Some(entry) = entry else {
                sf_missing.push(json!({
                    "kind": "soundfont",
                    "channel": ch,
                    "reason": "工程未配置该通道的音色库，且未传 --soundfont",
                }));
                continue;
            };
            let mut resolved = Vec::new();
            for e in entry
                .entries
                .iter()
                .filter(|e| e.enabled && !e.path.trim().is_empty())
            {
                match resolve_sf_path(&e.path, project_dir) {
                    Some(p) => resolved.push(p),
                    None => sf_missing.push(json!({
                        "kind": "soundfont",
                        "channel": ch,
                        "path": e.path,
                        "name": e.name,
                        "reason": "工程配置的音色库文件不存在",
                    })),
                }
            }
            if resolved.is_empty()
                && !sf_missing
                    .iter()
                    .any(|m| m.get("channel").and_then(Value::as_u64) == Some(u64::from(*ch)))
            {
                sf_missing.push(json!({
                    "kind": "soundfont",
                    "channel": ch,
                    "reason": "工程配置中没有启用且非空的音色库条目",
                }));
            }
            if !resolved.is_empty() {
                sf_by_channel.insert(*ch, resolved);
            }
        }
    } else {
        sf_source = "none";
        for ch in &active_channels {
            sf_missing.push(json!({
                "kind": "soundfont",
                "channel": ch,
                "reason": "工程没有音色库配置，且未传 --soundfont",
            }));
        }
    }
    if !sf_missing.is_empty() && !active_channels.is_empty() {
        return Err(CliError::missing_resource(
            "缺少渲染所需音色库资源；不会静默替换为其他音源",
            Value::Array(sf_missing),
        ));
    }

    // 构建并启动 CpuSynth（纯 CPU，无窗口/无音频设备）。
    let sf_load_start = std::time::Instant::now();
    let mut synth = CpuSynth::new(opts.sample_rate);
    synth.set_interpolation(opts.interpolation.code());
    synth.set_max_voices(opts.max_voices);
    synth.set_key_voice_limit(opts.key_voice_limit);
    for ch in 0..256u16 {
        let params = model.synth_params_at(ch as usize);
        if !params.is_default() {
            synth.set_synth_params(u32::from(ch), params);
        }
    }
    // 相同 paths 的通道一次加载（共享 key map 解析）
    let mut grouped: BTreeMap<Vec<PathBuf>, Vec<u32>> = BTreeMap::new();
    for (ch, paths) in &sf_by_channel {
        grouped
            .entry(paths.clone())
            .or_default()
            .push(u32::from(*ch));
    }
    for (paths, channels) in &grouped {
        if let Err(e) = synth.load_dense_soundfonts_many(channels, paths) {
            return Err(CliError::render(format!(
                "加载音色库失败（通道 {:?}，文件 {:?}）: {e}",
                channels, paths
            )));
        }
    }
    let sf_load_ms = sf_load_start.elapsed().as_secs_f64() * 1000.0;
    synth.load_events(built.events.clone());

    // 渲染到临时 WAV；全曲预滚（从 tick 0 开始），丢弃 from 之前的帧。
    let from_sample = tick_to_sample(from_tick, model, opts.sample_rate);
    let to_sample = tick_to_sample(to_tick, model, opts.sample_rate);
    let tail_frames = (u128::from(opts.tail_ms) * u128::from(opts.sample_rate) / 1000) as u64;
    let capture_end = to_sample.saturating_add(tail_frames);
    let expected_frames = capture_end.saturating_sub(from_sample);
    if capture_end <= from_sample {
        return Err(CliError::argument_with(
            "渲染区间换算后没有输出帧",
            json!({
                "kind": "invalid_range",
                "from_tick": from_tick,
                "to_tick": to_tick,
                "from_sample": from_sample,
                "to_sample": to_sample,
            }),
        ));
    }
    let (bit_name, bits, format) = opts.bit_depth.spec_value();
    let spec = WavSpec {
        channels: 2,
        sample_rate: opts.sample_rate,
        bits_per_sample: bits,
        sample_format: format,
    };
    let tmp = temp_beside(&opts.output);
    let mut writer = match WavWriter::create(&tmp, spec) {
        Ok(w) => w,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(CliError::render(format!(
                "无法创建临时 WAV {}: {e}",
                tmp.display()
            )));
        }
    };
    let buffer_count = usize::from(built.max_note_channel) + 1;
    let mut buffers: Vec<yinhe_mixer::ChannelBuffers> = (0..buffer_count.max(1))
        .map(|_| yinhe_mixer::ChannelBuffers {
            left: vec![0.0; BLOCK_FRAMES],
            right: vec![0.0; BLOCK_FRAMES],
        })
        .collect();
    let kills_before = yinhe_synth::cpu_synth::KEY_VOICE_LIMIT_KILLS.swap(0, Ordering::Relaxed);
    let render_start = std::time::Instant::now();
    let mut frames_written: u64 = 0;
    let mut peak_abs: f32 = 0.0;
    let mut sum_sq: f64 = 0.0;
    let render_result: Result<(), String> = (|| {
        while synth.sample_position() < capture_end {
            let sample_start = synth.sample_position();
            synth.render_range(&mut buffers, 0, BLOCK_FRAMES);
            let block_end = sample_start + BLOCK_FRAMES as u64;
            if block_end <= from_sample || sample_start >= capture_end {
                continue;
            }
            let start_i = from_sample.saturating_sub(sample_start) as usize;
            let end_i = (capture_end.min(block_end) - sample_start) as usize;
            for i in start_i..end_i {
                let mut l = 0.0f32;
                let mut r = 0.0f32;
                for buf in &buffers {
                    l += buf.left[i];
                    r += buf.right[i];
                }
                l = l.clamp(-1.0, 1.0);
                r = r.clamp(-1.0, 1.0);
                peak_abs = peak_abs.max(l.abs()).max(r.abs());
                sum_sq += f64::from(l) * f64::from(l) + f64::from(r) * f64::from(r);
                match opts.bit_depth {
                    BitDepth::Bit16 => {
                        writer
                            .write_sample((l * 32767.0).round() as i16)
                            .map_err(|e| e.to_string())?;
                        writer
                            .write_sample((r * 32767.0).round() as i16)
                            .map_err(|e| e.to_string())?;
                    }
                    BitDepth::Bit24 => {
                        writer
                            .write_sample((l * 8_388_607.0).round() as i32)
                            .map_err(|e| e.to_string())?;
                        writer
                            .write_sample((r * 8_388_607.0).round() as i32)
                            .map_err(|e| e.to_string())?;
                    }
                    BitDepth::Bit32Float => {
                        writer.write_sample(l).map_err(|e| e.to_string())?;
                        writer.write_sample(r).map_err(|e| e.to_string())?;
                    }
                }
                frames_written += 1;
            }
        }
        Ok(())
    })();
    if let Err(e) = render_result {
        drop(writer);
        let _ = std::fs::remove_file(&tmp);
        return Err(CliError::render(format!("渲染/写 WAV 失败: {e}")));
    }
    if let Err(e) = writer.finalize() {
        let _ = std::fs::remove_file(&tmp);
        return Err(CliError::render(format!("完成 WAV 失败: {e}")));
    }
    if let Err(e) = std::fs::rename(&tmp, &opts.output) {
        let _ = std::fs::remove_file(&tmp);
        return Err(CliError::render(format!("发布 WAV 输出失败: {e}")));
    }
    let render_ms = render_start.elapsed().as_secs_f64() * 1000.0;
    let kills_after = yinhe_synth::cpu_synth::KEY_VOICE_LIMIT_KILLS.load(Ordering::Relaxed);
    let output_bytes = std::fs::metadata(&opts.output)
        .map(|m| m.len())
        .unwrap_or(0);
    let rms = if frames_written > 0 {
        (sum_sq / (frames_written as f64 * 2.0)).sqrt()
    } else {
        0.0
    };
    let sf_report: Vec<Value> = sf_by_channel
        .iter()
        .map(|(ch, paths)| {
            json!({
                "channel": ch,
                "paths": paths.iter().map(|p| json!({
                    "path": p.display().to_string(),
                    "format": soundfont_kind(p),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let mut warnings = loaded.warnings.clone();
    if built.notes_considered > 0 && built.notes_rendered == 0 {
        warnings.push(format!(
            "没有可渲染音符：全部 {} 个候选音符被力度阈值 {}/静音轨/0 BPM 剪切过滤",
            built.notes_considered, opts.ignore_velocity
        ));
    }
    if built.skipped_unsupported_lane_events > 0 {
        warnings.push(format!(
            "{} 条混音/插件参数自动化事件未参与离线渲染（仅内置音源 MIDI 自动化）",
            built.skipped_unsupported_lane_events
        ));
    }
    let audio_clips: usize = model.tracks.iter().map(|t| t.audio_clips.len()).sum();
    let audio_sources = model.audio_sources.len();
    if audio_clips > 0 || audio_sources > 0 {
        warnings.push(format!(
            "工程包含 {audio_sources} 个音频素材 / {audio_clips} 个音频片段，CLI 离线渲染仅渲染内置音源 MIDI 轨，未混入音频轨"
        ));
    }
    Ok(json!({
        "output": {
            "path": opts.output.display().to_string(),
            "format": "wav",
            "bytes": output_bytes,
            "container": "RIFF/WAVE PCM",
        },
        "input": loaded.load_json(),
        "range": {
            "from_tick": from_tick,
            "to_tick": to_tick,
            "interval": "[from, to)",
            "from_seconds": util::tick_seconds(model, from_tick),
            "to_seconds": util::tick_seconds(model, to_tick),
            "from_sample": from_sample,
            "to_sample": to_sample,
            "preroll": {
                "mode": "render_from_tick_0_discard_before_from",
                "preroll_frames": from_sample,
                "correctness": "包含片段起点前持续音、踏板、CC、弯音、Program Change 与自动化历史；首版从曲首预滚并丢弃前段",
            },
            "tail_ms": opts.tail_ms,
            "tail_frames": tail_frames,
        },
        "audio": {
            "engine": "yinhe-cpu-cpusynth",
            "engine_backend": "CpuSynth",
            "renders_without_window": true,
            "requires_audio_output_device": false,
            "sample_rate": opts.sample_rate,
            "channels": 2,
            "bit_depth": bit_name,
            "bits_per_sample": bits,
            "frames": frames_written,
            "expected_frames": expected_frames,
            "duration_seconds": frames_written as f64 / f64::from(opts.sample_rate),
            "peak_abs": peak_abs,
            "rms": rms,
        },
        "soundfonts": {
            "source": sf_source,
            "explicit_override": !opts.soundfonts.is_empty(),
            "loaded": sf_report,
            "missing": [],
        },
        "settings": {
            "max_voices": opts.max_voices,
            "key_voice_limit": opts.key_voice_limit,
            "ignore_velocity": opts.ignore_velocity,
            "automation_density": opts.automation_density,
            "interpolation": format!("{:?}", opts.interpolation).to_lowercase(),
            "respect_mute_solo": !opts.include_muted,
            "include_muted": opts.include_muted,
            "midi_only_automation": true,
            "plugins_loaded": false,
        },
        "events": {
            "note_events": built.note_events,
            "control_events": built.control_events,
            "notes_considered": built.notes_considered,
            "notes_rendered": built.notes_rendered,
        },
        "dropped_voices": {
            "key_voice_limit_kills": kills_after.saturating_sub(0),
            "key_voice_limit_kills_previous_global_counter": kills_before,
            "peak_voices": synth.peak_voices(),
            "max_voices": opts.max_voices,
            "key_voice_limit": opts.key_voice_limit,
            "note": "peak_voices/key_voice_limit_kills 来自 CpuSynth 诊断计数",
        },
        "unsupported_content": {
            "audio_sources": audio_sources,
            "audio_clips": audio_clips,
            "audio_tracks": model.tracks.iter().filter(|t| t.kind == yinhe_core::TrackKind::Audio).map(|t| json!({"uuid": t.uuid, "name": t.name})).collect::<Vec<_>>(),
            "unsupported_automation_events": built.skipped_unsupported_lane_events,
            "unsupported_automation_targets": built.unsupported_lane_targets,
            "plugins": "CLI 离线渲染只加载内置 CpuSynth，不加载 CLAP/VST3 乐器或效果插件；依赖插件的工程请用桌面版渲染",
            "mixer_effects": "CLI 离线渲染直接使用 CpuSynth 通道合成，不应用混音台 insert/推子/发送链",
        },
        "timing": {
            "load_ms": load_ms,
            "soundfont_load_ms": sf_load_ms,
            "render_ms": render_ms,
        },
        "warnings": warnings,
    }))
}
