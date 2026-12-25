//! CpuSynth 实时合成流基准（in-memory 事件 → CpuSynth → 空输出块）。
//!
//! 不接入 CoreMIDI/CoreAudio：在 48 kHz、指定块长（默认 256 帧，对应 5.33 ms
//! 截止时间）下模拟按真实时间线到达的显式 NoteOn/NoteOff/CC/PB 流，统计每块
//! 事件派发 + CpuSynth 渲染耗时、超时块数、峰值复音与内存。用于回答
//! 「M5 使用 Starry Studio Grand 在 48 kHz/256 帧下能持续处理多少实时音符」。
//!
//! 示例：
//!   cargo run --release -p yinhe-audio --example realtime_synth_bench -- \
//!     --scenario short --sf starry --rate 10000 --duration 1
//!   cargo run --release -p yinhe-audio --example realtime_synth_bench -- \
//!     --scenario midi --sf starry \
//!     --midi "/Users/jieneng/Music/MIDIs/tau2.5.9.mid" --start-sec 321 --duration 1
//!
//! 场景：
//!   short      按 rate（音符/秒）生成短音符（1ms gate）
//!   retrigger  同一通道同一键按 rate 重复短音
//!   burst      同一采样点 count 个 NoteOn（默认 100000），后续 NoteOff
//!   sustain    voices 个长音持续整段（默认 2048）
//!   pedal      CC64 踩下 + 按 rate 的短音（voice 在踏板期间积累）
//!   cc         64 个长音 + 按 rate 的高密度 CC/弯音
//!   midi       真实 MIDI 文件在 [start_sec, start_sec+duration] 的原始事件流
//!
//! 音色：`--sf simple`（合成单采样 SFZ）/ `gm`（GeneralUser-GS.sf2）/
//!       `starry`（Starry Studio Grand v2.7）/ 任意 `.sf2`/`.sfz` 路径。

use std::time::Instant;

use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};
use yinhe_audio::MidiInputMessage;
use yinhe_audio::synth::{CpuSynth, SynthEvent};
use yinhe_mixer::ChannelBuffers;
use yinhe_types::Interpolation;

const SAMPLE_RATE: u32 = 48_000;
const SIMPLE_SFZ_NAME: &str = "yinhe-rt-bench-simple";
const GM_SF2: &str = "/Users/jieneng/Music/Soundfonts/GeneralUser-GS.sf2";
const STARRY_SFZ: &str = "/Users/jieneng/Music/Soundfonts/Starry Studio Grand v2.7~/Presets/A_Standard/Studio Grand - Standard (No Hammer).sfz";

#[derive(Clone, Debug)]
struct TimedMsg {
    sample: u64,
    message: MidiInputMessage,
}

struct Args {
    scenario: String,
    sf: String,
    midi: String,
    start_sec: f64,
    duration: f64,
    rate: f64,
    block: usize,
    max_voices: usize,
    per_key: usize,
    count: usize,
    voices: usize,
    gate_ms: f64,
    threads: usize,
    keys: usize,
    key_mode: String,
    breakdown: bool,
    rounds: usize,
    force_segmented: bool,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            scenario: "short".into(),
            sf: "starry".into(),
            midi: String::new(),
            start_sec: 0.0,
            duration: 1.0,
            rate: 10_000.0,
            block: 256,
            max_voices: 14_336,
            per_key: 4,
            count: 100_000,
            voices: 2_048,
            gate_ms: 1.0,
            threads: 0,
            keys: 61,
            key_mode: "cycle".into(),
            breakdown: false,
            rounds: 1,
            force_segmented: false,
        }
    }
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut val = || it.next().ok_or_else(|| format!("{flag} 缺少参数值"));
        match flag.as_str() {
            "--scenario" => args.scenario = val()?,
            "--sf" => args.sf = val()?,
            "--midi" => args.midi = val()?,
            "--start-sec" => args.start_sec = val()?.parse().map_err(|_| "start-sec 非数字")?,
            "--duration" => args.duration = val()?.parse().map_err(|_| "duration 非数字")?,
            "--rate" => args.rate = val()?.parse().map_err(|_| "rate 非数字")?,
            "--block" => args.block = val()?.parse().map_err(|_| "block 非整数")?,
            "--max-voices" => args.max_voices = val()?.parse().map_err(|_| "max-voices 非整数")?,
            "--per-key" => args.per_key = val()?.parse().map_err(|_| "per-key 非整数")?,
            "--count" => args.count = val()?.parse().map_err(|_| "count 非整数")?,
            "--voices" => args.voices = val()?.parse().map_err(|_| "voices 非整数")?,
            "--gate-ms" => args.gate_ms = val()?.parse().map_err(|_| "gate-ms 非数字")?,
            "--threads" => args.threads = val()?.parse().map_err(|_| "threads 非整数")?,
            "--keys" => args.keys = val()?.parse().map_err(|_| "keys 非整数")?,
            "--key-mode" => args.key_mode = val()?,
            "--breakdown" => args.breakdown = true,
            "--rounds" => args.rounds = val()?.parse().map_err(|_| "rounds 非整数")?,
            "--force-segmented" => args.force_segmented = true,
            "--help" | "-h" => {
                return Err(usage());
            }
            other => return Err(format!("未知选项 {other}")),
        }
    }
    if args.block == 0
        || args.duration <= 0.0
        || args.rate <= 0.0
        || args.max_voices == 0
        || args.gate_ms <= 0.0
        || args.keys == 0
        || args.rounds == 0
    {
        return Err("block/duration/rate/max-voices/gate-ms/keys/rounds 必须为正".into());
    }
    if !matches!(args.key_mode.as_str(), "cycle" | "same" | "random") {
        return Err("key-mode 只支持 cycle|same|random".into());
    }
    Ok(args)
}

fn resolve_soundfont(sf: &str) -> Result<std::path::PathBuf, String> {
    match sf {
        "simple" => {
            let dir =
                std::env::temp_dir().join(format!("{SIMPLE_SFZ_NAME}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let wav = dir.join("tone.wav");
            let sfz = dir.join("tone.sfz");
            if !sfz.exists() {
                let mut w = hound::WavWriter::create(
                    &wav,
                    hound::WavSpec {
                        channels: 1,
                        sample_rate: SAMPLE_RATE,
                        bits_per_sample: 16,
                        sample_format: hound::SampleFormat::Int,
                    },
                )
                .map_err(|e| e.to_string())?;
                for i in 0..SAMPLE_RATE as usize {
                    let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / SAMPLE_RATE as f32)
                        .sin()
                        * 0.6;
                    w.write_sample((s * i16::MAX as f32) as i16)
                        .map_err(|e| e.to_string())?;
                }
                w.finalize().map_err(|e| e.to_string())?;
                std::fs::write(&sfz, "<region>\nsample=tone.wav key=60\n")
                    .map_err(|e| e.to_string())?;
            }
            Ok(sfz)
        }
        "gm" => Ok(GM_SF2.into()),
        "starry" => Ok(STARRY_SFZ.into()),
        path => Ok(path.into()),
    }
}

fn usage() -> String {
    "用法: realtime_synth_bench --scenario short|retrigger|burst|sustain|pedal|cc|midi --sf simple|gm|starry|<path> [--midi path] [--start-sec S] [--duration S] [--rate N] [--block N] [--max-voices N] [--per-key N] [--count N] [--voices N] [--gate-ms MS] [--threads N] [--keys N] [--key-mode cycle|same|random] [--breakdown] [--rounds N] [--force-segmented]".into()
}

fn getrusage_stats() -> (f64, f64, f64) {
    unsafe {
        let mut ru: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut ru) != 0 {
            return (0.0, 0.0, 0.0);
        }
        let user = ru.ru_utime.tv_sec as f64 + ru.ru_utime.tv_usec as f64 / 1e6;
        let sys = ru.ru_stime.tv_sec as f64 + ru.ru_stime.tv_usec as f64 / 1e6;
        let maxrss = if cfg!(target_os = "macos") {
            ru.ru_maxrss as f64 / (1024.0 * 1024.0)
        } else {
            ru.ru_maxrss as f64 / 1024.0
        };
        (user, sys, maxrss)
    }
}

fn note_on(channel: u8, key: u8, velocity: u8) -> MidiInputMessage {
    MidiInputMessage::NoteOn {
        channel,
        key,
        velocity,
    }
}

fn note_off(channel: u8, key: u8) -> MidiInputMessage {
    MidiInputMessage::NoteOff { channel, key }
}

fn key_for(seq: usize) -> u8 {
    36 + (seq % 61) as u8
}

/// 按 `--key-mode` / `--keys` 生成 (channel, key)。
fn key_channel_for(seq: usize, mode: &str, keys: usize) -> (u8, u8) {
    match mode {
        "same" => ((seq % 16) as u8, 60),
        "random" => {
            // 确定性 LCG：key 落在 36..36+keys，channel 0..16。
            let mut x = (seq as u64)
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            x ^= x >> 33;
            let key = 36 + (x as usize % keys.min(61)) as u8;
            let ch = ((x >> 32) % 16) as u8;
            (ch, key)
        }
        _ => ((seq / keys % 16) as u8, 36 + (seq % keys.min(61)) as u8),
    }
}

fn generate_synthetic(args: &Args) -> Result<Vec<TimedMsg>, String> {
    let total_samples = (args.duration * f64::from(SAMPLE_RATE)).round() as u64;
    let mut events: Vec<TimedMsg> = Vec::new();
    match args.scenario.as_str() {
        "short" => {
            let notes = (args.rate * args.duration).round().max(1.0) as usize;
            let gate = (SAMPLE_RATE as f64 * args.gate_ms / 1000.0).round() as u64;
            events.reserve(notes * 2);
            for i in 0..notes {
                let on = (i as f64 * f64::from(SAMPLE_RATE) / args.rate).round() as u64;
                if on >= total_samples {
                    break;
                }
                let (ch, key) = key_channel_for(i, &args.key_mode, args.keys);
                let vel = (64 + (i % 64) as u8).min(127);
                events.push(TimedMsg {
                    sample: on,
                    message: note_on(ch, key, vel),
                });
                events.push(TimedMsg {
                    sample: on + gate,
                    message: note_off(ch, key),
                });
            }
        }
        "retrigger" => {
            let notes = (args.rate * args.duration).round().max(1.0) as usize;
            let gate = (SAMPLE_RATE as f64 * args.gate_ms / 1000.0).round() as u64;
            events.reserve(notes * 2);
            for i in 0..notes {
                let on = (i as f64 * f64::from(SAMPLE_RATE) / args.rate).round() as u64;
                if on >= total_samples {
                    break;
                }
                events.push(TimedMsg {
                    sample: on,
                    message: note_on(0, 60, 100),
                });
                events.push(TimedMsg {
                    sample: on + gate,
                    message: note_off(0, 60),
                });
            }
        }
        "burst" => {
            let off = total_samples.saturating_sub(1);
            events.reserve(args.count * 2);
            for i in 0..args.count {
                let ch = (i % 16) as u8;
                let key = key_for(i);
                let vel = 1 + (i % 127) as u8;
                events.push(TimedMsg {
                    sample: 0,
                    message: note_on(ch, key, vel),
                });
                events.push(TimedMsg {
                    sample: off,
                    message: note_off(ch, key),
                });
            }
        }
        "sustain" => {
            let off = total_samples.saturating_sub(1);
            events.reserve(args.voices * 2);
            for i in 0..args.voices {
                let ch = (i / 61 % 16) as u8;
                let key = key_for(i);
                let vel = 64 + (i % 64) as u8;
                events.push(TimedMsg {
                    sample: 0,
                    message: note_on(ch, key, vel.min(127)),
                });
                events.push(TimedMsg {
                    sample: off,
                    message: note_off(ch, key),
                });
            }
        }
        "pedal" => {
            events.push(TimedMsg {
                sample: 0,
                message: MidiInputMessage::ControlChange {
                    channel: 0,
                    controller: 64,
                    value: 127,
                },
            });
            let notes = (args.rate * args.duration).round().max(1.0) as usize;
            let gate = (SAMPLE_RATE as f64 * args.gate_ms / 1000.0).round() as u64;
            for i in 0..notes {
                let on = (i as f64 * f64::from(SAMPLE_RATE) / args.rate).round() as u64;
                if on >= total_samples {
                    break;
                }
                let key = key_channel_for(i, &args.key_mode, args.keys).1;
                events.push(TimedMsg {
                    sample: on,
                    message: note_on(0, key, 100),
                });
                events.push(TimedMsg {
                    sample: on + gate,
                    message: note_off(0, key),
                });
            }
            events.push(TimedMsg {
                sample: total_samples.saturating_sub(1),
                message: MidiInputMessage::ControlChange {
                    channel: 0,
                    controller: 64,
                    value: 0,
                },
            });
        }
        "cc" => {
            for i in 0..64usize {
                events.push(TimedMsg {
                    sample: 0,
                    message: note_on((i % 16) as u8, key_for(i), 90),
                });
                events.push(TimedMsg {
                    sample: total_samples.saturating_sub(1),
                    message: note_off((i % 16) as u8, key_for(i)),
                });
            }
            let msgs = (args.rate * args.duration).round().max(1.0) as usize;
            for i in 0..msgs {
                let sample = (i as f64 * f64::from(SAMPLE_RATE) / args.rate).round() as u64;
                if sample >= total_samples {
                    break;
                }
                let ch = (i % 16) as u8;
                let msg = match i % 8 {
                    0 => MidiInputMessage::ControlChange {
                        channel: ch,
                        controller: 1,
                        value: (i % 128) as u8,
                    },
                    1 => MidiInputMessage::ControlChange {
                        channel: ch,
                        controller: 74,
                        value: (i % 128) as u8,
                    },
                    2 => MidiInputMessage::ControlChange {
                        channel: ch,
                        controller: 71,
                        value: (i % 128) as u8,
                    },
                    3 => MidiInputMessage::ControlChange {
                        channel: ch,
                        controller: 7,
                        value: (i % 128) as u8,
                    },
                    4 => MidiInputMessage::ControlChange {
                        channel: ch,
                        controller: 10,
                        value: (i % 128) as u8,
                    },
                    5 => MidiInputMessage::ControlChange {
                        channel: ch,
                        controller: 11,
                        value: (i % 128) as u8,
                    },
                    _ => MidiInputMessage::PitchBend {
                        channel: ch,
                        value: if i & 1 == 0 { 0 } else { 16_383 },
                    },
                };
                events.push(TimedMsg {
                    sample,
                    message: msg,
                });
            }
        }
        other => return Err(format!("未知 scenario {other}\n\n{}", usage())),
    }
    events.sort_by_key(|e| e.sample);
    Ok(events)
}

fn parse_midi_messages(msg: MidiMessage, channel: u8) -> Option<MidiInputMessage> {
    let channel = channel & 0x0F;
    Some(match msg {
        MidiMessage::NoteOn { key, vel } => {
            let velocity = vel.as_int();
            if velocity == 0 {
                note_off(channel, key.as_int())
            } else {
                note_on(channel, key.as_int(), velocity)
            }
        }
        MidiMessage::NoteOff { key, .. } => note_off(channel, key.as_int()),
        MidiMessage::Controller { controller, value } => MidiInputMessage::ControlChange {
            channel,
            controller: controller.as_int(),
            value: value.as_int(),
        },
        MidiMessage::ProgramChange { program } => MidiInputMessage::ProgramChange {
            channel,
            program: program.as_int(),
        },
        MidiMessage::ChannelAftertouch { vel } => MidiInputMessage::ChannelPressure {
            channel,
            value: vel.as_int(),
        },
        MidiMessage::Aftertouch { key, vel } => MidiInputMessage::PolyphonicPressure {
            channel,
            key: key.as_int(),
            value: vel.as_int(),
        },
        MidiMessage::PitchBend { bend } => MidiInputMessage::PitchBend {
            channel,
            value: bend.0.as_int(),
        },
    })
}

fn generate_from_midi(args: &Args) -> Result<Vec<TimedMsg>, String> {
    if args.midi.is_empty() {
        return Err("--scenario midi 需要 --midi <path>".into());
    }
    let raw = std::fs::read(&args.midi).map_err(|e| format!("读取 {}: {e}", args.midi))?;
    let smf = Smf::parse(&raw).map_err(|e| format!("解析 MIDI: {e}"))?;
    let ppq = match smf.header.timing {
        Timing::Metrical(t) => f64::from(t.as_int()),
        Timing::Timecode(..) => return Err("暂不支持 SMPTE timecode MIDI".into()),
    };
    // 第一遍：收集 tempo 变化（按 tick 排序）。
    let mut tempos: Vec<(u64, u32)> = vec![(0, 500_000)];
    for track in &smf.tracks {
        let mut tick = 0u64;
        for ev in track {
            tick += ev.delta.as_int() as u64;
            if let TrackEventKind::Meta(MetaMessage::Tempo(us)) = ev.kind {
                tempos.push((tick, us.as_int()));
            }
        }
    }
    tempos.sort_by_key(|&(tick, _)| tick);
    let tick_to_seconds = |ticks: u64| -> f64 {
        let mut last_tick = 0u64;
        let mut current_us = 500_000u32;
        let mut secs = 0.0f64;
        for &(tick, us) in &tempos {
            if tick > ticks {
                break;
            }
            secs += (tick - last_tick) as f64 * f64::from(current_us) / (ppq * 1_000_000.0);
            last_tick = tick;
            current_us = us;
        }
        secs + (ticks - last_tick) as f64 * f64::from(current_us) / (ppq * 1_000_000.0)
    };
    let start = args.start_sec.max(0.0);
    let end = start + args.duration;
    let mut raw_events: Vec<(u64, u8, MidiInputMessage)> = Vec::new();
    // 预扫描每个通道在窗口前生效的 bank/program，用于窗口首事件前补发初始音色。
    let mut bank_msb = [0u8; 16];
    let mut bank_lsb = [0u8; 16];
    let mut program = [0u8; 16];
    let mut passed_window: Vec<bool> = vec![false; 16];
    for track in &smf.tracks {
        let mut tick = 0u64;
        for ev in track {
            tick += ev.delta.as_int() as u64;
            let TrackEventKind::Midi { channel, message } = ev.kind else {
                continue;
            };
            let ch = channel.as_int() & 0x0F;
            match message {
                MidiMessage::Controller { controller, value } if controller.as_int() == 0 => {
                    bank_msb[ch as usize] = value.as_int();
                }
                MidiMessage::Controller { controller, value } if controller.as_int() == 32 => {
                    bank_lsb[ch as usize] = value.as_int();
                }
                MidiMessage::ProgramChange { program: p } => {
                    program[ch as usize] = p.as_int();
                }
                _ => {}
            }
            let secs = tick_to_seconds(tick);
            if secs < start || secs >= end {
                continue;
            }
            let Some(msg) = parse_midi_messages(message, ch) else {
                continue;
            };
            let sample = ((secs - start) * f64::from(SAMPLE_RATE)).round().max(0.0) as u64;
            if !passed_window[ch as usize] {
                passed_window[ch as usize] = true;
                raw_events.push((
                    sample,
                    ch,
                    MidiInputMessage::ControlChange {
                        channel: ch,
                        controller: 0,
                        value: bank_msb[ch as usize],
                    },
                ));
                raw_events.push((
                    sample,
                    ch,
                    MidiInputMessage::ControlChange {
                        channel: ch,
                        controller: 32,
                        value: bank_lsb[ch as usize],
                    },
                ));
                raw_events.push((
                    sample,
                    ch,
                    MidiInputMessage::ProgramChange {
                        channel: ch,
                        program: program[ch as usize],
                    },
                ));
            }
            raw_events.push((sample, ch, msg));
        }
    }
    raw_events.sort_by_key(|&(sample, _, _)| sample);
    Ok(raw_events
        .into_iter()
        .map(|(sample, _, message)| TimedMsg { sample, message })
        .collect())
}

fn send_cpu_event(synth: &mut CpuSynth, msg: MidiInputMessage, sample: u64) {
    let ch = |c: u8| c & 0x0F;
    match msg {
        MidiInputMessage::NoteOn {
            channel,
            key,
            velocity,
        } => {
            let channel = ch(channel);
            if velocity == 0 {
                synth.send_event(SynthEvent::NoteOff {
                    sample,
                    channel,
                    key,
                });
            } else {
                // 与物理 MIDI 直通一致：显式 NoteOff，end_sample 未知。
                synth.send_event(SynthEvent::NoteOn {
                    track: u16::from(channel),
                    sample,
                    channel,
                    key,
                    velocity,
                    end_sample: u64::MAX,
                });
            }
        }
        MidiInputMessage::NoteOff { channel, key } => {
            synth.send_event(SynthEvent::NoteOff {
                sample,
                channel: ch(channel),
                key,
            });
        }
        MidiInputMessage::ControlChange {
            channel,
            controller,
            value,
        } => {
            synth.send_event(SynthEvent::Control {
                sample,
                channel: ch(channel),
                event: yinhe_audio::synth::ControlEvent::Raw(controller, f32::from(value)),
            });
        }
        MidiInputMessage::ProgramChange { channel, program } => {
            synth.send_event(SynthEvent::Control {
                sample,
                channel: ch(channel),
                event: yinhe_audio::synth::ControlEvent::ProgramChange(program),
            });
        }
        MidiInputMessage::ChannelPressure { channel, value } => {
            synth.send_event(SynthEvent::Control {
                sample,
                channel: ch(channel),
                event: yinhe_audio::synth::ControlEvent::ChannelPressure(f32::from(value)),
            });
        }
        MidiInputMessage::PolyphonicPressure {
            channel,
            key,
            value,
        } => {
            synth.send_event(SynthEvent::Control {
                sample,
                channel: ch(channel),
                event: yinhe_audio::synth::ControlEvent::KeyPressure {
                    key,
                    value: f32::from(value),
                },
            });
        }
        MidiInputMessage::PitchBend { channel, value } => {
            let bend = (f32::from(value.min(16_383)) - 8192.0) / 8192.0;
            synth.send_event(SynthEvent::Control {
                sample,
                channel: ch(channel),
                event: yinhe_audio::synth::ControlEvent::PitchBend(bend),
            });
        }
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let i = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[i.min(sorted.len() - 1)]
}

fn format_breakdown() -> String {
    use std::sync::atomic::Ordering::Relaxed;
    use yinhe_audio::synth::cpu_synth::{
        PROF_ADVANCE_NS, PROF_BLOCK_END_NS, PROF_DUE_RELEASE_NS, PROF_NOTE_OFF_NS, PROF_NOTE_ON_NS,
        PROF_ON_NEW_NS, PROF_ON_SELECT_NS, PROF_PAR_NS, PROF_REBUILD_NS, PROF_REDUCE_NS,
        PROF_RENDER_NS, PROF_RETAIN_NS, PROF_SEGMENTS, PROF_VOICE_CALLS, PROF_VOICE_FRAMES,
    };
    let ms = |c: &std::sync::atomic::AtomicU64| c.load(Relaxed) as f64 / 1e6;
    let render = ms(&PROF_RENDER_NS);
    let par = ms(&PROF_PAR_NS);
    let reduce = ms(&PROF_REDUCE_NS);
    let block_end = ms(&PROF_BLOCK_END_NS);
    let on = ms(&PROF_NOTE_ON_NS);
    let off = ms(&PROF_NOTE_OFF_NS);
    let due_release = ms(&PROF_DUE_RELEASE_NS);
    let residual = render - par - reduce - block_end - on - off - due_release;
    format!(
        "breakdown render_ms={render:.1} par_ms={par:.1} reduce_ms={reduce:.1} block_end_ms={block_end:.1} (advance={:.1} retain={:.1} rebuild={:.1}) note_on_ms={on:.1} (select={:.1} new={:.1}) note_off_ms={off:.1} due_release_ms={due_release:.1} residual_ms={residual:.1} segments={} voice_calls={} calls_per_seg={:.1} voice_frames={} ns_per_call={:.1} ns_per_frame={:.1}",
        ms(&PROF_ADVANCE_NS),
        ms(&PROF_RETAIN_NS),
        ms(&PROF_REBUILD_NS),
        ms(&PROF_ON_SELECT_NS),
        ms(&PROF_ON_NEW_NS),
        PROF_SEGMENTS.load(Relaxed),
        PROF_VOICE_CALLS.load(Relaxed),
        PROF_VOICE_CALLS.load(Relaxed) as f64 / PROF_SEGMENTS.load(Relaxed).max(1) as f64,
        PROF_VOICE_FRAMES.load(Relaxed),
        PROF_PAR_NS.load(Relaxed) as f64 / PROF_VOICE_CALLS.load(Relaxed).max(1) as f64,
        PROF_PAR_NS.load(Relaxed) as f64 / PROF_VOICE_FRAMES.load(Relaxed).max(1) as f64,
    )
}

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}\n{}", usage());
            std::process::exit(2);
        }
    };
    let sf_path = match resolve_soundfont(&args.sf) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("音色库准备失败: {e}");
            std::process::exit(2);
        }
    };
    let events = match args.scenario.as_str() {
        "midi" => generate_from_midi(&args),
        _ => generate_synthetic(&args),
    };
    let events = match events {
        Ok(e) => e,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let (_, _, rss_before) = getrusage_stats();
    let load_start = Instant::now();
    let pool = if args.threads > 0 {
        match rayon::ThreadPoolBuilder::new()
            .num_threads(args.threads)
            .thread_name(|i| format!("rt-bench-synth-{i}"))
            .build()
        {
            Ok(p) => Some(std::sync::Arc::new(p)),
            Err(e) => {
                eprintln!("创建线程池失败: {e}");
                std::process::exit(2);
            }
        }
    } else {
        None
    };
    let mut synth = CpuSynth::new_with_pool(SAMPLE_RATE, pool);
    synth.set_interpolation(Interpolation::Linear.code());
    synth.set_max_voices(args.max_voices);
    synth.set_key_voice_limit((args.per_key > 0).then_some(args.per_key));
    let denses: Vec<u32> = (0..16).collect();
    if let Err(e) = synth.load_dense_soundfonts_many(&denses, std::slice::from_ref(&sf_path)) {
        eprintln!("加载音色库失败 {}: {e}", sf_path.display());
        std::process::exit(2);
    }
    let load_ms = load_start.elapsed().as_secs_f64() * 1000.0;
    let (_, _, rss_after_load) = getrusage_stats();

    let frames = args.block;
    let deadline_ms = frames as f64 / f64::from(SAMPLE_RATE) * 1000.0;
    let total_blocks =
        ((args.duration * f64::from(SAMPLE_RATE)).round() as u64).div_ceil(frames as u64);
    let mut buffers: Vec<ChannelBuffers> = (0..16)
        .map(|_| ChannelBuffers {
            left: vec![0.0; frames],
            right: vec![0.0; frames],
        })
        .collect();
    let messages: u64 = events.len() as u64;
    for round in 0..args.rounds {
        if round > 0 {
            synth.seek(0);
        }
        let mut cursor = 0usize;
        let mut block_times_ms: Vec<f64> = Vec::with_capacity(total_blocks as usize);
        let mut missed = 0u64;
        let mut late_events = 0u64;
        let mut output_peak = 0.0f32;
        let mut peak_voices = 0usize;
        if args.breakdown {
            yinhe_audio::synth::cpu_synth::reset_prof_counters();
            yinhe_audio::synth::cpu_synth::set_prof_timing(true);
        }
        let render_start = Instant::now();
        for block in 0..total_blocks {
            let block_start = block * frames as u64;
            let block_end = block_start + frames as u64;
            let t0 = Instant::now();
            if args.force_segmented {
                // 诊断：每块开头放一条 Starry 未使用的 CC20，强制走按事件切段路径。
                send_cpu_event(
                    &mut synth,
                    MidiInputMessage::ControlChange {
                        channel: 0,
                        controller: 20,
                        value: 0,
                    },
                    block_start,
                );
            }
            while cursor < events.len() && events[cursor].sample < block_end {
                let sample = events[cursor].sample;
                if sample < block_start {
                    late_events += 1;
                }
                send_cpu_event(&mut synth, events[cursor].message, sample.max(block_start));
                cursor += 1;
            }
            synth.render_range(&mut buffers, 0, frames);
            let elapsed = t0.elapsed();
            let ms = elapsed.as_secs_f64() * 1000.0;
            block_times_ms.push(ms);
            if ms > deadline_ms {
                missed += 1;
            }
            let stats = synth.voice_stats();
            peak_voices = peak_voices.max(stats.alive());
            for buf in &buffers {
                for &s in buf.left.iter().chain(buf.right.iter()) {
                    output_peak = output_peak.max(s.abs());
                }
            }
        }
        let total_render = render_start.elapsed();
        if args.breakdown {
            yinhe_audio::synth::cpu_synth::set_prof_timing(false);
        }
        let audio_secs = total_blocks as f64 * frames as f64 / f64::from(SAMPLE_RATE);
        let realtime_x = audio_secs / total_render.as_secs_f64().max(f64::MIN_POSITIVE);
        let mut sorted_ms = block_times_ms.clone();
        sorted_ms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let stats = synth.voice_stats();
        let total_ms = total_render.as_secs_f64() * 1000.0;
        let (cpu_user, cpu_sys, peak_rss_mb) = getrusage_stats();
        println!(
            "round={} scenario={} sf={} sf_path={} block_frames={} sr={} duration_secs={:.3} blocks={} messages={} gate_ms={} per_key={} max_voices={} key_mode={} keys={} threads={}",
            round + 1,
            args.scenario,
            args.sf,
            sf_path.display(),
            frames,
            SAMPLE_RATE,
            audio_secs,
            total_blocks,
            messages,
            args.gate_ms,
            args.per_key,
            args.max_voices,
            args.key_mode,
            args.keys,
            args.threads,
        );
        println!(
            "deadline_ms={:.3} missed_blocks={} missed_pct={:.3} realtime_x={:.2} total_render_ms={:.1} event_late={}",
            deadline_ms,
            missed,
            missed as f64 / total_blocks.max(1) as f64 * 100.0,
            realtime_x,
            total_ms,
            late_events
        );
        println!(
            "block_ms p50={:.3} p99={:.3} p99.9={:.3} max={:.3}",
            percentile(&sorted_ms, 0.50),
            percentile(&sorted_ms, 0.99),
            percentile(&sorted_ms, 0.999),
            sorted_ms.last().copied().unwrap_or(0.0)
        );
        println!(
            "voices peak={} active_end={} fading_end={} evicted_per_key={} evicted_global={} peak_active_reported={}",
            peak_voices,
            stats.active,
            stats.fading,
            stats.evicted_per_key,
            stats.evicted_global,
            stats.peak_active
        );
        println!(
            "audio_peak={:.6} load_ms={:.1} rss_mb before_load={:.1} after_load={:.1} peak={:.1} cpu_ms user={:.1} sys={:.1}",
            output_peak,
            load_ms,
            rss_before,
            rss_after_load,
            peak_rss_mb,
            cpu_user * 1000.0,
            cpu_sys * 1000.0
        );
        if args.breakdown {
            println!("{}", format_breakdown());
        }
    }
}
