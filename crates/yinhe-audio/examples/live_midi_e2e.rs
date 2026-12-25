//! C/D 层端到端实验：跨进程 CoreMIDI → 生产实时队列 → 连续时间调度 →
//! `LiveSynth`（CpuSynth + 16 通道 DSP）→ 空输出（null）或真实 CoreAudio。
//!
//! 用法（release）：
//!   cargo run --release -p yinhe-audio --example live_midi_e2e -- \
//!     --output null --sf starry --scenario short --rate 7500 --duration 1
//!   cargo run --release -p yinhe-audio --example live_midi_e2e -- \
//!     --output coreaudio --sf starry --scenario midi \
//!     --midi /Users/jieneng/Music/MIDIs/tau2.5.9.mid --start-sec 321 --duration 3
//!
//! 跨进程：父进程创建 CoreMIDI 虚拟输入目的端（`MidiInputStream::open_virtual_with`），
//! 子进程（同一二进制 `--sender`）按时间线通过 CoreMIDI raw 发送 MIDI 字节流。
//! 父进程的 live sink 把解析后的事件写入 `midi_live_queue`（生产队列），由
//! `LiveSynth`（生产实时合成核心与调度器）消费。指标含队列峰值/累计丢弃、
//! 调度迟到、pending 峰值、panic/溢出、活跃复音、块耗时 p50/p99/p99.9/max、
//! 超时块、真实设备欠载（coreaudio）与 CPU/RSS。

#[cfg(target_os = "macos")]
mod imp {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};
    use yinhe_audio::live_synth::LiveSynth;
    use yinhe_audio::{
        LiveBlockClock, MidiInputMessage, OutputClockAnchor, TimedLiveMidiMessage, midi_live_queue,
    };
    use yinhe_midi_io::{MidiEvent, MidiInputStream};

    const SAMPLE_RATE: u32 = 48_000;
    const SIMPLE_SFZ_NAME: &str = "yinhe-e2e-simple";
    const GM_SF2: &str = "/Users/jieneng/Music/Soundfonts/GeneralUser-GS.sf2";
    const STARRY_SFZ: &str = "/Users/jieneng/Music/Soundfonts/Starry Studio Grand v2.7~/Presets/A_Standard/Studio Grand - Standard (No Hammer).sfz";

    #[derive(Clone, Debug)]
    struct Args {
        sender_port: Option<String>,
        output: String,
        sf: String,
        scenario: String,
        midi: String,
        start_sec: f64,
        duration: f64,
        rate: f64,
        gate_ms: f64,
        keys: usize,
        key_mode: String,
        count: usize,
        block: usize,
        adaptive: bool,
        max_voices: usize,
        per_key: usize,
        queue_capacity: usize,
        target_frames: usize,
    }

    impl Default for Args {
        fn default() -> Self {
            Self {
                sender_port: None,
                output: "null".into(),
                sf: "starry".into(),
                scenario: "short".into(),
                midi: String::new(),
                start_sec: 0.0,
                duration: 1.0,
                rate: 7500.0,
                gate_ms: 1.0,
                keys: 61,
                key_mode: "cycle".into(),
                count: 100_000,
                block: 256,
                adaptive: false,
                max_voices: 14_336,
                per_key: 4,
                queue_capacity: 65_536,
                target_frames: 0,
            }
        }
    }

    fn usage() -> String {
        "用法: live_midi_e2e --output null|coreaudio --sf simple|gm|starry|<path> --scenario short|burst|midi [--midi path] [--start-sec S] [--duration S] [--rate N] [--gate-ms MS] [--keys N] [--key-mode cycle|same|random] [--count N] [--block N] [--adaptive] [--max-voices N] [--per-key N] [--queue-capacity N]".into()
    }

    fn parse_args() -> Result<Args, String> {
        let mut a = Args::default();
        let mut it = std::env::args().skip(1);
        if let Some(first) = it.next() {
            if first == "--sender" {
                a.sender_port = Some(it.next().ok_or("--sender 缺少端口名")?);
            } else {
                // 常规参数：把第一个参数放回解析（无迭代器回退，直接处理）。
                parse_flag(&mut a, &first, &mut it)?;
            }
        }
        while let Some(flag) = it.next() {
            parse_flag(&mut a, &flag, &mut it)?;
        }
        if a.block == 0
            || a.duration <= 0.0
            || a.rate <= 0.0
            || a.max_voices == 0
            || a.queue_capacity == 0
        {
            return Err("block/duration/rate/max-voices/queue-capacity 必须为正".into());
        }
        Ok(a)
    }

    fn parse_flag(
        a: &mut Args,
        flag: &str,
        it: &mut impl Iterator<Item = String>,
    ) -> Result<(), String> {
        let mut val = || it.next().ok_or_else(|| format!("{flag} 缺少参数值"));
        match flag {
            "--output" => a.output = val()?,
            "--sf" => a.sf = val()?,
            "--scenario" => a.scenario = val()?,
            "--midi" => a.midi = val()?,
            "--start-sec" => a.start_sec = val()?.parse().map_err(|_| "start-sec 非数字")?,
            "--duration" => a.duration = val()?.parse().map_err(|_| "duration 非数字")?,
            "--rate" => a.rate = val()?.parse().map_err(|_| "rate 非数字")?,
            "--gate-ms" => a.gate_ms = val()?.parse().map_err(|_| "gate-ms 非数字")?,
            "--keys" => a.keys = val()?.parse().map_err(|_| "keys 非整数")?,
            "--key-mode" => a.key_mode = val()?,
            "--count" => a.count = val()?.parse().map_err(|_| "count 非整数")?,
            "--block" => a.block = val()?.parse().map_err(|_| "block 非整数")?,
            "--adaptive" => a.adaptive = true,
            "--max-voices" => a.max_voices = val()?.parse().map_err(|_| "max-voices 非整数")?,
            "--per-key" => a.per_key = val()?.parse().map_err(|_| "per-key 非整数")?,
            "--queue-capacity" => {
                a.queue_capacity = val()?.parse().map_err(|_| "queue-capacity 非整数")?
            }
            "--target-frames" => {
                a.target_frames = val()?.parse().map_err(|_| "target-frames 非整数")?
            }
            "--help" | "-h" => return Err(usage()),
            other => return Err(format!("未知选项 {other}\n{}", usage())),
        }
        Ok(())
    }

    fn resolve_soundfont(sf: &str) -> Result<PathBuf, String> {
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
                        let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32
                            / SAMPLE_RATE as f32)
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

    fn percentile(sorted: &[f64], p: f64) -> f64 {
        if sorted.is_empty() {
            return 0.0;
        }
        let i = ((sorted.len() - 1) as f64 * p).round() as usize;
        sorted[i.min(sorted.len() - 1)]
    }

    fn wait_until(deadline: Instant) {
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remain = deadline - now;
            if remain > Duration::from_micros(500) {
                std::thread::sleep(remain - Duration::from_micros(500));
            } else {
                std::hint::spin_loop();
            }
        }
    }

    fn midi_event_to_message(ev: &MidiEvent) -> Option<MidiInputMessage> {
        Some(match *ev {
            MidiEvent::NoteOn {
                channel,
                key,
                velocity,
            } => MidiInputMessage::NoteOn {
                channel,
                key,
                velocity,
            },
            MidiEvent::NoteOff { channel, key } => MidiInputMessage::NoteOff { channel, key },
            MidiEvent::ControlChange {
                channel,
                controller,
                value,
            } => MidiInputMessage::ControlChange {
                channel,
                controller,
                value,
            },
            MidiEvent::ProgramChange { channel, program } => {
                MidiInputMessage::ProgramChange { channel, program }
            }
            MidiEvent::ChannelPressure { channel, value } => {
                MidiInputMessage::ChannelPressure { channel, value }
            }
            MidiEvent::PolyphonicPressure {
                channel,
                key,
                value,
            } => MidiInputMessage::PolyphonicPressure {
                channel,
                key,
                value,
            },
            MidiEvent::PitchBend { channel, value } => {
                MidiInputMessage::PitchBend { channel, value }
            }
            MidiEvent::System { .. } => return None,
        })
    }

    // ───────────────────────── 发送子进程 ─────────────────────────

    fn key_channel_for(seq: usize, mode: &str, keys: usize) -> (u8, u8) {
        match mode {
            "same" => ((seq % 16) as u8, 60),
            "random" => {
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

    fn parse_midi_bytes(message: MidiMessage, ch: u8) -> Option<[u8; 3]> {
        let ch = ch & 0x0F;
        Some(match message {
            MidiMessage::NoteOn { key, vel } => [0x90 | ch, key.as_int(), vel.as_int()],
            MidiMessage::NoteOff { key, vel } => [0x80 | ch, key.as_int(), vel.as_int()],
            MidiMessage::Controller { controller, value } => {
                [0xB0 | ch, controller.as_int(), value.as_int()]
            }
            MidiMessage::ProgramChange { program } => [0xC0 | ch, program.as_int(), 0],
            MidiMessage::ChannelAftertouch { vel } => [0xD0 | ch, vel.as_int(), 0],
            MidiMessage::Aftertouch { key, vel } => [0xA0 | ch, key.as_int(), vel.as_int()],
            MidiMessage::PitchBend { bend } => {
                let v = bend.0.as_int();
                [0xE0 | ch, (v & 0x7F) as u8, ((v >> 7) & 0x7F) as u8]
            }
        })
    }

    type SenderGroup = (u64, Vec<[u8; 3]>);

    fn generate_sender_groups(a: &Args) -> Result<Vec<SenderGroup>, String> {
        let mut events: Vec<(u64, [u8; 3])> = Vec::new();
        match a.scenario.as_str() {
            "short" => {
                let notes = (a.rate * a.duration).round().max(1.0) as usize;
                let gate = (SAMPLE_RATE as f64 * a.gate_ms / 1000.0).round() as u64;
                let total_samples = (a.duration * f64::from(SAMPLE_RATE)).round() as u64;
                for i in 0..notes {
                    let on = (i as f64 * f64::from(SAMPLE_RATE) / a.rate).round() as u64;
                    if on >= total_samples {
                        break;
                    }
                    let (ch, key) = key_channel_for(i, &a.key_mode, a.keys);
                    let vel = (64 + (i % 64) as u8).min(127);
                    events.push((on, [0x90 | (ch & 0x0F), key, vel]));
                    events.push((on + gate, [0x80 | (ch & 0x0F), key, 0]));
                }
            }
            "burst" => {
                for i in 0..a.count {
                    let ch = (i % 16) as u8;
                    let key = 36 + (i % 61) as u8;
                    let vel = 1 + (i % 127) as u8;
                    events.push((0, [0x90 | ch, key, vel]));
                }
            }
            "midi" => {
                if a.midi.is_empty() {
                    return Err("--scenario midi 需要 --midi".into());
                }
                let raw = std::fs::read(&a.midi).map_err(|e| format!("读取 {}: {e}", a.midi))?;
                let smf = Smf::parse(&raw).map_err(|e| format!("解析 MIDI: {e}"))?;
                let ppq = match smf.header.timing {
                    Timing::Metrical(t) => f64::from(t.as_int()),
                    Timing::Timecode(..) => return Err("暂不支持 SMPTE MIDI".into()),
                };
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
                        secs +=
                            (tick - last_tick) as f64 * f64::from(current_us) / (ppq * 1_000_000.0);
                        last_tick = tick;
                        current_us = us;
                    }
                    secs + (ticks - last_tick) as f64 * f64::from(current_us) / (ppq * 1_000_000.0)
                };
                let start = a.start_sec.max(0.0);
                let end = start + a.duration;
                let mut bank_msb = [0u8; 16];
                let mut bank_lsb = [0u8; 16];
                let mut program = [0u8; 16];
                let mut passed = [false; 16];
                for track in &smf.tracks {
                    let mut tick = 0u64;
                    for ev in track {
                        tick += ev.delta.as_int() as u64;
                        let TrackEventKind::Midi { channel, message } = ev.kind else {
                            continue;
                        };
                        let ch = channel.as_int() & 0x0F;
                        match message {
                            MidiMessage::Controller { controller, value }
                                if controller.as_int() == 0 =>
                            {
                                bank_msb[ch as usize] = value.as_int()
                            }
                            MidiMessage::Controller { controller, value }
                                if controller.as_int() == 32 =>
                            {
                                bank_lsb[ch as usize] = value.as_int()
                            }
                            MidiMessage::ProgramChange { program: p } => {
                                program[ch as usize] = p.as_int()
                            }
                            _ => {}
                        }
                        let secs = tick_to_seconds(tick);
                        if secs < start || secs >= end {
                            continue;
                        }
                        let Some(bytes) = parse_midi_bytes(message, ch) else {
                            continue;
                        };
                        let sample =
                            ((secs - start) * f64::from(SAMPLE_RATE)).round().max(0.0) as u64;
                        if !passed[ch as usize] {
                            passed[ch as usize] = true;
                            events.push((sample, [0xB0 | ch, 0, bank_msb[ch as usize]]));
                            events.push((sample, [0xB0 | ch, 32, bank_lsb[ch as usize]]));
                            events.push((sample, [0xC0 | ch, program[ch as usize], 0]));
                        }
                        events.push((sample, bytes));
                    }
                }
            }
            other => return Err(format!("未知 scenario {other}")),
        }
        events.sort_by_key(|&(sample, _)| sample);
        let mut groups: Vec<SenderGroup> = Vec::new();
        for (sample, bytes) in events {
            match groups.last_mut() {
                Some((s, v)) if *s == sample => v.push(bytes),
                _ => groups.push((sample, vec![bytes])),
            }
        }
        Ok(groups)
    }

    fn find_coremidi_destination(dest_name: &str) -> coremidi::Destination {
        for _ in 0..800 {
            for dest in coremidi::Destinations {
                if dest.display_name().as_deref() == Some(dest_name) {
                    return dest;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("发送子进程未发现目标 {dest_name}");
    }

    fn run_sender(port: &str, a: &Args) -> Result<(), String> {
        let groups = generate_sender_groups(a)?;
        let total: u64 = groups.iter().map(|(_, v)| v.len() as u64).sum();
        let client = coremidi::Client::new("yinhe-e2e-child").map_err(|e| e.to_string())?;
        let output_port = client
            .output_port("yinhe-e2e-child-out")
            .map_err(|e| e.to_string())?;
        let destination = find_coremidi_destination(port);
        println!("ready");
        let _ = std::io::stdout().flush();
        let mut go = [0u8; 1];
        let _ = std::io::stdin().lock().read_exact(&mut go);
        let start = Instant::now();
        let mut packet_buffer = coremidi::PacketBuffer::with_capacity(4096 * 4 + 256);
        for (sample, messages) in &groups {
            let due = start + Duration::from_secs_f64(*sample as f64 / f64::from(SAMPLE_RATE));
            wait_until(due);
            for chunk in messages.chunks(4096) {
                packet_buffer.clear();
                for msg in chunk {
                    packet_buffer.push_data(0, msg);
                }
                let _ = output_port.send(&destination, &packet_buffer);
            }
        }
        let send_ms = start.elapsed().as_secs_f64() * 1000.0;
        println!("done {total} {send_ms:.1}");
        let _ = std::io::stdout().flush();
        let mut ack = [0u8; 1];
        let _ = std::io::stdin().lock().read_exact(&mut ack);
        Ok(())
    }

    // ───────────────────────── 父进程 ─────────────────────────

    #[derive(Default)]
    struct RenderMetrics {
        block_ms: Vec<f64>,
        missed: u64,
        peak_voices: usize,
        audio_peak: f32,
        pace_slip_blocks: u64,
        max_start_late_ms: f64,
        blocks: u64,
    }

    impl RenderMetrics {
        fn record(&mut self, ms: f64, deadline_ms: f64, voices: usize, peak: f32) {
            self.blocks += 1;
            self.block_ms.push(ms);
            if ms > deadline_ms {
                self.missed += 1;
            }
            self.peak_voices = self.peak_voices.max(voices);
            self.audio_peak = self.audio_peak.max(peak);
        }
    }

    fn peak_of(l: &[f32], r: &[f32]) -> f32 {
        l.iter()
            .chain(r.iter())
            .fold(0.0f32, |m, &s| m.max(s.abs()))
    }

    #[derive(Default)]
    struct Snapshot {
        queue_peak: usize,
        queue_end: usize,
        queue_dropped: u64,
        overflow_events: u64,
        panic_count: u64,
        scheduled_events: u64,
        late_events: u64,
        late_total_frames: u64,
        late_max_frames: u64,
        pending_peak: usize,
        pending_end: usize,
        active_end: usize,
        fading_end: usize,
        peak_active_reported: usize,
        evicted_per_key: u64,
        evicted_global: u64,
        rejected_onsets: u64,
        effective_budget: usize,
        configured_max: usize,
    }

    fn snapshot(synth: &LiveSynth) -> Snapshot {
        let q = synth.queue_stats().unwrap_or_default();
        let s = synth.schedule_stats();
        let v = synth.voice_stats();
        Snapshot {
            queue_peak: q.peak_occupancy,
            queue_end: q.occupancy,
            queue_dropped: q.dropped_total,
            overflow_events: synth.overflow_count(),
            panic_count: synth.panic_count(),
            scheduled_events: s.scheduled_events,
            late_events: s.late_events,
            late_total_frames: s.late_total_frames,
            late_max_frames: s.late_max_frames,
            pending_peak: s.pending_peak,
            pending_end: s.pending_now,
            active_end: v.active,
            fading_end: v.fading,
            peak_active_reported: v.peak_active,
            evicted_per_key: v.evicted_per_key,
            evicted_global: v.evicted_global,
            rejected_onsets: v.rejected_onsets,
            effective_budget: synth.effective_voice_budget(),
            configured_max: synth.max_voices(),
        }
    }

    fn run_null(synth: &mut LiveSynth, a: &Args, measure_start: Instant) -> RenderMetrics {
        let frames = a.block;
        let deadline_ms = frames as f64 / f64::from(SAMPLE_RATE) * 1000.0;
        let total_blocks =
            ((a.duration * f64::from(SAMPLE_RATE)).round() as u64).div_ceil(frames as u64);
        let anchor = OutputClockAnchor {
            instant: measure_start,
            frame: 0,
            sample_rate: SAMPLE_RATE,
        };
        let mut l = vec![0.0f32; frames];
        let mut r = vec![0.0f32; frames];
        let mut m = RenderMetrics::default();
        for block in 0..total_blocks {
            let due = measure_start
                + Duration::from_secs_f64(block as f64 * frames as f64 / f64::from(SAMPLE_RATE));
            wait_until(due);
            let late_ms = Instant::now().saturating_duration_since(due).as_secs_f64() * 1000.0;
            if late_ms > 0.5 {
                m.pace_slip_blocks += 1;
                m.max_start_late_ms = m.max_start_late_ms.max(late_ms);
            }
            synth.set_block_clock(LiveBlockClock {
                anchor,
                block_frame: block * frames as u64,
                frames: frames as u32,
            });
            let t0 = Instant::now();
            let _ = synth.render_block(frames, &mut l, &mut r, 0.5);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            let peak = peak_of(&l, &r);
            m.record(ms, deadline_ms, synth.active_voices(), peak);
        }
        m
    }

    fn run_coreaudio_scene(
        synth: LiveSynth,
        a: &Args,
        child_in: &mut impl Write,
    ) -> Result<(RenderMetrics, u64, u64, String, Snapshot), String> {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

        let frames = a.block;
        let deadline_ms = frames as f64 / f64::from(SAMPLE_RATE) * 1000.0;
        let target_frames = if a.target_frames > 0 {
            a.target_frames.max(frames)
        } else {
            512usize.max(frames)
        };
        let ring_frames = 16_384usize;
        let (mut prod, mut cons) = rtrb::RingBuffer::<f32>::new(ring_frames * 2);
        let buffered = Arc::new(AtomicUsize::new(0));
        let measure_active = Arc::new(AtomicBool::new(false));
        let underrun_frames = Arc::new(AtomicU64::new(0));
        let underrun_callbacks = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let metrics = Arc::new(std::sync::Mutex::new(RenderMetrics::default()));
        let renderer_stop = Arc::clone(&stop);
        let renderer_buffered = Arc::clone(&buffered);
        let renderer_active = Arc::clone(&measure_active);
        let renderer_metrics = Arc::clone(&metrics);
        let mut synth = synth;
        let renderer = std::thread::Builder::new()
            .name("e2e-renderer".into())
            .spawn(move || {
                let mut l = vec![0.0f32; frames];
                let mut r = vec![0.0f32; frames];
                while !renderer_stop.load(Ordering::Relaxed) {
                    let queued = renderer_buffered.load(Ordering::Relaxed);
                    if queued + frames > target_frames {
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    let headroom = (queued as f32 / target_frames as f32).clamp(0.0, 1.0);
                    let active = renderer_active.load(Ordering::Relaxed);
                    let t0 = Instant::now();
                    let _ = synth.render_block(frames, &mut l, &mut r, headroom);
                    let ms = t0.elapsed().as_secs_f64() * 1000.0;
                    for i in 0..frames {
                        while prod.push(l[i]).is_err() {
                            std::hint::spin_loop();
                        }
                        while prod.push(r[i]).is_err() {
                            std::hint::spin_loop();
                        }
                    }
                    renderer_buffered.fetch_add(frames, Ordering::Relaxed);
                    if active {
                        let peak = peak_of(&l, &r);
                        if let Ok(mut m) = renderer_metrics.lock() {
                            m.record(ms, deadline_ms, synth.active_voices(), peak);
                        }
                    }
                }
                synth
            })
            .map_err(|e| e.to_string())?;

        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or("没有可用的 CoreAudio 默认输出设备")?;
        let cfg = cpal::StreamConfig {
            channels: 2,
            sample_rate: SAMPLE_RATE,
            buffer_size: cpal::BufferSize::Fixed(frames as u32),
        };
        let cb_active = Arc::clone(&measure_active);
        let cb_buffered = Arc::clone(&buffered);
        let cb_underrun_frames = Arc::clone(&underrun_frames);
        let cb_underrun_cbs = Arc::clone(&underrun_callbacks);
        let cb_err = Arc::new(AtomicBool::new(false));
        let cb_err2 = Arc::clone(&cb_err);
        let data_cb = move |data: &mut [f32], _info: &cpal::OutputCallbackInfo| {
            let mut popped = 0usize;
            for slot in data.iter_mut() {
                match cons.pop() {
                    Ok(v) => {
                        *slot = v;
                        popped += 1;
                    }
                    Err(_) => break,
                }
            }
            if popped < data.len() {
                let missing = data.len() - popped;
                data[popped..].fill(0.0);
                if cb_active.load(Ordering::Relaxed) {
                    cb_underrun_frames.fetch_add((missing / 2) as u64, Ordering::Relaxed);
                    cb_underrun_cbs.fetch_add(1, Ordering::Relaxed);
                }
            }
            let popped_frames = popped / 2;
            let cur = cb_buffered.load(Ordering::Relaxed);
            cb_buffered.store(cur.saturating_sub(popped_frames), Ordering::Relaxed);
        };
        let err_cb = move |e: cpal::Error| {
            eprintln!("[e2e] CoreAudio stream error: {e}");
            cb_err2.store(true, Ordering::Relaxed);
        };
        let stream = device
            .build_output_stream(cfg, data_cb, err_cb, None)
            .map_err(|e| format!("CoreAudio build_output_stream(Fixed({frames})) 失败: {e}"))?;
        stream.play().map_err(|e| e.to_string())?;
        // 先让渲染线程把 ring 预填到目标水位，避免启动阶段被算成欠载。
        let prefill_deadline = Instant::now() + Duration::from_millis(500);
        while buffered.load(Ordering::Relaxed) < target_frames && Instant::now() < prefill_deadline
        {
            std::thread::sleep(Duration::from_millis(2));
        }
        underrun_frames.store(0, Ordering::Relaxed);
        underrun_callbacks.store(0, Ordering::Relaxed);
        measure_active.store(true, Ordering::Relaxed);
        let _ = child_in.write_all(b"g");
        let _ = child_in.flush();
        std::thread::sleep(Duration::from_secs_f64(a.duration + 0.15));
        measure_active.store(false, Ordering::Relaxed);
        stop.store(true, Ordering::Relaxed);
        let synth = renderer.join().map_err(|_| "renderer thread panicked")?;
        let _ = stream.pause();
        drop(stream);
        let m = metrics
            .lock()
            .map(|mut m| std::mem::take(&mut *m))
            .unwrap_or_default();
        let snap = snapshot(&synth);
        Ok((
            m,
            underrun_frames.load(Ordering::Relaxed),
            underrun_callbacks.load(Ordering::Relaxed),
            if cb_err.load(Ordering::Relaxed) {
                "error".into()
            } else {
                "ok".into()
            },
            snap,
        ))
    }

    fn spawn_sender(
        port_name: &str,
        a: &Args,
    ) -> Result<
        (
            std::process::Child,
            std::process::ChildStdin,
            BufReader<std::process::ChildStdout>,
        ),
        String,
    > {
        let _ = a;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut cmd = Command::new(exe);
        cmd.arg("--sender").arg(port_name);
        for arg in std::env::args().skip(1) {
            cmd.arg(arg);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("启动发送子进程失败: {e}"))?;
        let child_in = child.stdin.take().ok_or("子进程 stdin")?;
        let mut reader = BufReader::new(child.stdout.take().ok_or("子进程 stdout")?);
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("发送子进程在 ready 前退出".into());
            }
            if line.starts_with("ready") {
                break;
            }
        }
        Ok((child, child_in, reader))
    }

    fn finish_sender(
        child: &mut std::process::Child,
        child_in: &mut impl Write,
        reader: &mut BufReader<std::process::ChildStdout>,
    ) {
        let _ = child_in.write_all(b"q");
        let _ = child_in.flush();
        let mut done = String::new();
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if line.starts_with("done") {
                        done = line.trim().to_string();
                    }
                }
            }
        }
        match child.wait() {
            Ok(status) => eprintln!("[e2e] 发送子进程结束: {status} {done}"),
            Err(e) => eprintln!("[e2e] 等待发送子进程失败: {e}"),
        }
    }

    #[allow(clippy::too_many_arguments)] // 基准报告字段按测量维度透传
    fn print_report(
        a: &Args,
        snap: &Snapshot,
        received: u64,
        metrics: &RenderMetrics,
        underruns: u64,
        underrun_cbs: u64,
        device_status: &str,
        load_ms: f64,
        rss_before: f64,
        rss_after_load: f64,
    ) {
        let mut block_ms = metrics.block_ms.clone();
        block_ms.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
        let deadline_ms = a.block as f64 / f64::from(SAMPLE_RATE) * 1000.0;
        let audio_secs = metrics.blocks as f64 * a.block as f64 / f64::from(SAMPLE_RATE);
        let total_ms: f64 = metrics.block_ms.iter().sum();
        let realtime_x = if total_ms > 0.0 {
            audio_secs / (total_ms / 1000.0)
        } else {
            0.0
        };
        let (user, sys, maxrss) = getrusage_stats();
        println!(
            "config output={} sf={} scenario={} block_frames={} target_frames={} duration_secs={:.2} adaptive={} max_voices={} per_key={} queue_capacity={} midi={} start_sec={}",
            a.output,
            a.sf,
            a.scenario,
            a.block,
            if a.target_frames > 0 {
                a.target_frames.max(a.block)
            } else {
                512usize.max(a.block)
            },
            a.duration,
            if a.adaptive { "on" } else { "off" },
            a.max_voices,
            a.per_key,
            a.queue_capacity,
            if a.midi.is_empty() { "-" } else { &a.midi },
            a.start_sec
        );
        println!(
            "queue received={} peak={} end_occupancy={} dropped_total={} overflow_events={} panic_count={} schedule_late={} late_total_frames={} late_max_frames={} pending_peak={} pending_end={} scheduled_events={}",
            received,
            snap.queue_peak,
            snap.queue_end,
            snap.queue_dropped,
            snap.overflow_events,
            snap.panic_count,
            snap.late_events,
            snap.late_total_frames,
            snap.late_max_frames,
            snap.pending_peak,
            snap.pending_end,
            snap.scheduled_events
        );
        println!(
            "render blocks={} deadline_ms={:.3} missed_blocks={} missed_pct={:.3} realtime_x={:.2} block_ms p50={:.3} p99={:.3} p99.9={:.3} max={:.3} pace_slip_blocks={} max_start_late_ms={:.3}",
            metrics.blocks,
            deadline_ms,
            metrics.missed,
            if metrics.blocks > 0 {
                metrics.missed as f64 / metrics.blocks as f64 * 100.0
            } else {
                0.0
            },
            realtime_x,
            percentile(&block_ms, 0.50),
            percentile(&block_ms, 0.99),
            percentile(&block_ms, 0.999),
            block_ms.last().copied().unwrap_or(0.0),
            metrics.pace_slip_blocks,
            metrics.max_start_late_ms,
        );
        println!(
            "voices peak_sampled={} active_end={} fading_end={} peak_active_reported={} evicted_per_key={} evicted_global={} rejected_onsets={} effective_budget={} configured_max={}",
            metrics.peak_voices,
            snap.active_end,
            snap.fading_end,
            snap.peak_active_reported,
            snap.evicted_per_key,
            snap.evicted_global,
            snap.rejected_onsets,
            snap.effective_budget,
            snap.configured_max,
        );
        println!(
            "output audio_peak={:.6} underrun_frames={} underrun_callbacks={} device_status={} load_ms={:.1} rss_mb before_load={:.1} after_load={:.1} peak={:.1} cpu_ms user={:.1} sys={:.1}",
            metrics.audio_peak,
            underruns,
            underrun_cbs,
            device_status,
            load_ms,
            rss_before,
            rss_after_load,
            maxrss,
            user * 1000.0,
            sys * 1000.0,
        );
    }

    fn run_parent_impl(a: &Args) -> Result<(), String> {
        let sf_path = resolve_soundfont(&a.sf)?;
        let port_name = format!("yinhe-synth-e2e-{}-{}", std::process::id(), a.block);
        let (mut tx, rx) = midi_live_queue(a.queue_capacity);
        let received = Arc::new(AtomicU64::new(0));
        let cb_received = Arc::clone(&received);
        let input = MidiInputStream::open_virtual_with(
            &port_name,
            Some(move |item: &yinhe_midi_io::TimedMidiEvent| {
                let Some(message) = midi_event_to_message(&item.event) else {
                    return;
                };
                cb_received.fetch_add(1, Ordering::Relaxed);
                tx.send(TimedLiveMidiMessage {
                    at: item.instant,
                    message,
                });
            }),
        )
        .map_err(|e| format!("创建虚拟 CoreMIDI 目标失败: {e}"))?;

        let (_, _, rss_before) = getrusage_stats();
        let load_start = Instant::now();
        let mut synth = LiveSynth::new(SAMPLE_RATE, 0, None);
        synth
            .load_soundfonts(std::slice::from_ref(&sf_path))
            .map_err(|e| format!("加载音色库失败 {}: {e}", sf_path.display()))?;
        let load_ms = load_start.elapsed().as_secs_f64() * 1000.0;
        let (_, _, rss_after_load) = getrusage_stats();
        synth.set_max_voices(a.max_voices);
        synth.set_key_voice_limit((a.per_key > 0).then_some(a.per_key));
        synth.set_adaptive_budget(a.adaptive);
        synth.attach_input_queue(rx);

        let (mut child, mut child_in, mut child_reader) = spawn_sender(&port_name, a)?;
        let (metrics, underruns, underrun_cbs, device_status, snap) = match a.output.as_str() {
            "null" => {
                let start = Instant::now();
                let _ = child_in.write_all(b"g");
                let _ = child_in.flush();
                let metrics = run_null(&mut synth, a, start);
                let snap = snapshot(&synth);
                (metrics, 0u64, 0u64, "none".to_string(), snap)
            }
            "coreaudio" => {
                let (m, u, c, status, snap) = run_coreaudio_scene(synth, a, &mut child_in)?;
                (m, u, c, status, snap)
            }
            other => return Err(format!("未知 output {other}（仅 null|coreaudio）")),
        };
        finish_sender(&mut child, &mut child_in, &mut child_reader);
        let received = received.load(Ordering::Relaxed);
        print_report(
            a,
            &snap,
            received,
            &metrics,
            underruns,
            underrun_cbs,
            &device_status,
            load_ms,
            rss_before,
            rss_after_load,
        );
        drop(input);
        Ok(())
    }

    pub fn main() {
        let a = match parse_args() {
            Ok(a) => a,
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(2);
            }
        };
        if let Some(port) = a.sender_port.as_deref() {
            if let Err(e) = run_sender(port, &a) {
                eprintln!("发送子进程失败: {e}");
                std::process::exit(2);
            }
            return;
        }
        if let Err(e) = run_parent_impl(&a) {
            eprintln!("{e}");
            std::process::exit(2);
        }
    }
}

#[cfg(target_os = "macos")]
fn main() {
    imp::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("live_midi_e2e 仅支持 macOS CoreMIDI/CoreAudio");
}
