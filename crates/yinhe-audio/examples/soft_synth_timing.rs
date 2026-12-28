//! Yinhe Synth 生产 `SoftSynthService` 时序/抖动专项基准。
//!
//! 覆盖：
//! - A：独立发送子进程高精度按理论时间发 MIDI → CoreMIDI → 生产服务；
//! - B：模拟 Prelude 20ms 定时器批量发送（同一 tick 内到期事件一起发送）；
//! - C：独立监听器记录外部发送端（例如 Prelude）的 CoreMIDI 到达间隔；
//! - D：引擎内部播放参考（`LiveSynth` 直接按输出块时间轴调度，无 CoreMIDI/线程）；
//!   场景支持固定间隔（10/17/50ms，可叠加同时发声音符密度）与真实 MIDI 文件片段。
//!
//! 用法（macOS，release）：
//! ```sh
//! cargo run --release -p yinhe-audio --example soft_synth_timing -- \
//!   --sender-kind a --interval-ms 10 --duration 2 --output null
//! cargo run --release -p yinhe-audio --example soft_synth_timing -- \
//!   --sender-kind b --interval-ms 17 --duration 2 --prelude-tick-ms 20
//! cargo run --release -p yinhe-audio --example soft_synth_timing -- --listen --listen-duration 8
//! cargo run --release -p yinhe-audio --example soft_synth_timing -- \
//!   --scenario midi --midi <path.mid> --start-sec 321 --duration 1 --sf /path/GeneralUser-GS.sf2
//! cargo run --release -p yinhe-audio --example soft_synth_timing -- --internal-ref --interval-ms 10 --duration 2
//! ```

#[cfg(target_os = "macos")]
mod imp {
    use std::collections::{BTreeMap, HashMap, VecDeque};
    use std::fs::File;
    use std::io::{BufRead, BufReader, BufWriter, Read, Write};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};
    use serde_json::{Value, json};
    use yinhe_audio::live_synth::LiveSynth;
    use yinhe_audio::{
        LiveBlockClock, MidiInputMessage, OutputClockAnchor, SoftSynthConfig, SoftSynthOutputMode,
        SoftSynthService, SoftSynthState, SoftSynthTimingProbe, TimedLiveMidiMessage,
        TimingPcmBlock, TimingScheduleRecord, encode_wav_bytes, midi_live_queue,
    };
    use yinhe_midi_io::{MidiEvent, MidiInputStream, TimedMidiEvent};
    use yinhe_types::Interpolation;

    const SAMPLE_RATE: u32 = 48_000;
    const BLOCK_FRAMES: usize = 256;
    const TARGET_FRAMES: usize = 1024;
    const RECORD_BYTES: usize = 32;
    const LOG_MAGIC: &[u8; 4] = b"YHTS";

    #[derive(Clone, Debug)]
    struct Args {
        sender_child: bool,
        listen: bool,
        internal_ref: bool,
        sender_kind: String,
        scenario: String,
        interval_ms: f64,
        duration: f64,
        notes_per_event: usize,
        gate_ms: f64,
        prelude_tick_ms: f64,
        output: String,
        sf: String,
        midi: String,
        start_sec: f64,
        port: String,
        send_log: String,
        listen_duration: f64,
        volume: f32,
        max_voices: usize,
        per_key: usize,
        adaptive: bool,
        label: String,
    }

    impl Default for Args {
        fn default() -> Self {
            Self {
                sender_child: false,
                listen: false,
                internal_ref: false,
                sender_kind: "a".into(),
                scenario: "fixed".into(),
                interval_ms: 10.0,
                duration: 2.0,
                notes_per_event: 1,
                gate_ms: 2.0,
                prelude_tick_ms: 20.0,
                output: "null".into(),
                sf: "click".into(),
                midi: String::new(),
                start_sec: 0.0,
                port: String::new(),
                send_log: String::new(),
                listen_duration: 8.0,
                volume: 0.5,
                max_voices: 14_336,
                per_key: 4,
                adaptive: true,
                label: String::new(),
            }
        }
    }

    fn parse_args() -> Result<Args, String> {
        let mut a = Args::default();
        let mut it = std::env::args().skip(1);
        while let Some(flag) = it.next() {
            let mut val = || it.next().ok_or_else(|| format!("{flag} 缺少参数值"));
            match flag.as_str() {
                "--sender-child" => a.sender_child = true,
                "--listen" => a.listen = true,
                "--internal-ref" => a.internal_ref = true,
                "--sender-kind" => a.sender_kind = val()?,
                "--scenario" => a.scenario = val()?,
                "--interval-ms" => a.interval_ms = parse_f64(&val()?, "interval-ms")?,
                "--duration" => a.duration = parse_f64(&val()?, "duration")?,
                "--notes-per-event" => a.notes_per_event = parse_usize(&val()?, "notes-per-event")?,
                "--gate-ms" => a.gate_ms = parse_f64(&val()?, "gate-ms")?,
                "--prelude-tick-ms" => a.prelude_tick_ms = parse_f64(&val()?, "prelude-tick-ms")?,
                "--output" => a.output = val()?,
                "--sf" => a.sf = val()?,
                "--midi" => a.midi = val()?,
                "--start-sec" => a.start_sec = parse_f64(&val()?, "start-sec")?,
                "--port" => a.port = val()?,
                "--send-log" => a.send_log = val()?,
                "--listen-duration" => a.listen_duration = parse_f64(&val()?, "listen-duration")?,
                "--volume" => a.volume = parse_f64(&val()?, "volume")? as f32,
                "--max-voices" => a.max_voices = parse_usize(&val()?, "max-voices")?,
                "--per-key" => a.per_key = parse_usize(&val()?, "per-key")?,
                "--adaptive" => a.adaptive = true,
                "--no-adaptive" => a.adaptive = false,
                "--label" => a.label = val()?,
                "--help" | "-h" => return Err(usage()),
                other => return Err(format!("未知选项 {other}\n{}", usage())),
            }
        }
        if a.interval_ms <= 0.0 || a.duration <= 0.0 || a.notes_per_event == 0 {
            return Err("interval-ms/duration/notes-per-event 必须为正".into());
        }
        if !matches!(a.sender_kind.as_str(), "a" | "b") {
            return Err("--sender-kind 仅支持 a|b".into());
        }
        if !matches!(a.scenario.as_str(), "fixed" | "midi") {
            return Err("--scenario 仅支持 fixed|midi".into());
        }
        if !matches!(a.output.as_str(), "null" | "device") {
            return Err("--output 仅支持 null|device".into());
        }
        Ok(a)
    }

    fn parse_f64(s: &str, name: &str) -> Result<f64, String> {
        s.parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or_else(|| format!("{name} 不是合法数字: {s}"))
    }

    fn parse_usize(s: &str, name: &str) -> Result<usize, String> {
        s.parse::<usize>()
            .map_err(|_| format!("{name} 不是合法无符号整数: {s}"))
    }

    fn usage() -> String {
        "用法: soft_synth_timing [选项]\n\
         --sender-kind a|b  发送端类型（A 高精度 / B Prelude 20ms 批量）\n\
         --scenario fixed|midi  场景\n\
         --interval-ms N --duration S --notes-per-event N --gate-ms MS\n\
         --prelude-tick-ms N  B 的定时器周期（默认 20ms）\n\
         --output null|device --sf click|<path> --volume 0.5\n\
         --midi <path> --start-sec S\n\
         --listen --listen-duration S  独立记录 CoreMIDI 到达间隔\n\
         --internal-ref  引擎内部参考（不经过 CoreMIDI）\n\
         --port <name> --label <text>"
            .into()
    }

    // ───────────────────────── 主机时钟 / 公共数据 ─────────────────────────

    #[repr(C)]
    struct MachTimebaseInfo {
        numer: u32,
        denom: u32,
    }
    unsafe extern "C" {
        fn mach_absolute_time() -> u64;
        fn mach_timebase_info(info: *mut MachTimebaseInfo) -> i32;
    }

    fn host_time_us() -> u64 {
        static SCALE: OnceLock<(u64, u64)> = OnceLock::new();
        let (numer, denom) = *SCALE.get_or_init(|| {
            let mut info = MachTimebaseInfo { numer: 0, denom: 0 };
            unsafe {
                mach_timebase_info(&mut info);
            }
            (u64::from(info.numer.max(1)), u64::from(info.denom.max(1)))
        });
        let ticks = unsafe { mach_absolute_time() };
        ((u128::from(ticks) * u128::from(numer)) / u128::from(denom) / 1000) as u64
    }

    #[derive(Clone, Copy, Debug)]
    struct OutMsg {
        len: u8,
        bytes: [u8; 3],
        kind: u8,
        channel: u8,
        key: u8,
        value: i16,
    }

    impl OutMsg {
        fn bytes(&self) -> &[u8] {
            &self.bytes[..usize::from(self.len.min(3))]
        }
    }

    fn msg_from_bytes(bytes: &[u8]) -> Option<OutMsg> {
        if bytes.is_empty() || bytes.len() > 3 {
            return None;
        }
        let status = bytes[0];
        if status & 0x80 == 0 || status >= 0xF0 {
            return None;
        }
        let kind = status & 0xF0;
        let channel = status & 0x0F;
        let data1 = bytes.get(1).copied().unwrap_or(0) & 0x7F;
        let data2 = bytes.get(2).copied().unwrap_or(0) & 0x7F;
        let mut out = [0u8; 3];
        out[..bytes.len()].copy_from_slice(bytes);
        let (kind_code, key, value) = match kind {
            0x80 => (2, data1, 0),
            0x90 => {
                if data2 == 0 {
                    (2, data1, 0)
                } else {
                    (1, data1, i16::from(data2))
                }
            }
            0xA0 => (6, data1, i16::from(data2)),
            0xB0 => (3, data1, i16::from(data2)),
            0xC0 => (4, data1, 0),
            0xD0 => (5, 0, i16::from(data1)),
            0xE0 => (7, 0, ((((data2 as u16) << 7) | data1 as u16) as i16)),
            _ => return None,
        };
        Some(OutMsg {
            len: bytes.len() as u8,
            bytes: out,
            kind: kind_code,
            channel,
            key,
            value,
        })
    }

    fn note_on(channel: u8, key: u8, velocity: u8) -> OutMsg {
        OutMsg {
            len: 3,
            bytes: [0x90 | (channel & 0x0F), key, velocity],
            kind: 1,
            channel: channel & 0x0F,
            key,
            value: i16::from(velocity),
        }
    }

    #[derive(Clone, Debug)]
    struct TimelineGroup {
        theory_us: u64,
        messages: Vec<OutMsg>,
    }

    fn build_fixed_timeline(a: &Args) -> Vec<TimelineGroup> {
        let duration_us = (a.duration * 1_000_000.0).round() as u64;
        let interval_us = (a.interval_ms * 1000.0).round().max(1.0) as u64;
        let _ = (a.gate_ms, (a.gate_ms * 1000.0).round().max(0.0) as u64);
        let mut map: BTreeMap<u64, Vec<OutMsg>> = BTreeMap::new();
        let mut group = 0usize;
        let mut off = 0u64;
        while off < duration_us {
            for j in 0..a.notes_per_event {
                let key = 36 + ((group * a.notes_per_event + j) % 61) as u8;
                // 使用 16 个通道轮转，确保通道独立 DSP 与复音路径都被覆盖。
                let ch = ((group + j) % 16) as u8;
                // 计时基准只发 NoteOn：使用一次性短采样，音尾自然结束；
                // 避免 Prelude 20ms 批量模型把极短 NoteOn/NoteOff 落在同一 tick
                // 造成静音，干扰起音时序测量。
                map.entry(off).or_default().push(note_on(ch, key, 100));
            }
            group += 1;
            off = off.saturating_add(interval_us);
        }
        map.into_iter()
            .map(|(theory_us, messages)| TimelineGroup {
                theory_us,
                messages,
            })
            .collect()
    }

    fn parse_midi_bytes(message: MidiMessage, ch: u8) -> Option<[u8; 3]> {
        let c = ch & 0x0F;
        Some(match message {
            MidiMessage::NoteOn { key, vel } => [0x90 | c, key.as_int(), vel.as_int()],
            MidiMessage::NoteOff { key, vel } => [0x80 | c, key.as_int(), vel.as_int()],
            MidiMessage::Controller { controller, value } => {
                [0xB0 | c, controller.as_int(), value.as_int()]
            }
            MidiMessage::ProgramChange { program } => [0xC0 | c, program.as_int(), 0],
            MidiMessage::ChannelAftertouch { vel } => [0xD0 | c, vel.as_int(), 0],
            MidiMessage::Aftertouch { key, vel } => [0xA0 | c, key.as_int(), vel.as_int()],
            MidiMessage::PitchBend { bend } => {
                let v = bend.0.as_int();
                [0xE0 | c, (v & 0x7F) as u8, ((v >> 7) & 0x7F) as u8]
            }
        })
    }

    fn build_midi_timeline(a: &Args) -> Result<Vec<TimelineGroup>, String> {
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
        // 合并同 tick 的 tempo，并预计算累计秒数（大 MIDI 事件多，不能逐事件线性扫 tempo）。
        let mut tempo_ticks: Vec<u64> = Vec::new();
        let mut tempo_us: Vec<u32> = Vec::new();
        for (tick, us) in tempos {
            if tempo_ticks.last() == Some(&tick) {
                if let Some(last) = tempo_us.last_mut() {
                    *last = us;
                }
            } else {
                tempo_ticks.push(tick);
                tempo_us.push(us);
            }
        }
        let mut tempo_prefix = vec![0.0f64; tempo_ticks.len()];
        for i in 1..tempo_ticks.len() {
            let dt = tempo_ticks[i] - tempo_ticks[i - 1];
            tempo_prefix[i] =
                tempo_prefix[i - 1] + dt as f64 * f64::from(tempo_us[i - 1]) / (ppq * 1_000_000.0);
        }
        let tick_to_seconds = |ticks: u64| -> f64 {
            let idx = tempo_ticks
                .partition_point(|&t| t <= ticks)
                .saturating_sub(1);
            let base = tempo_prefix[idx];
            let dt = ticks.saturating_sub(tempo_ticks[idx]);
            base + dt as f64 * f64::from(tempo_us[idx]) / (ppq * 1_000_000.0)
        };
        let start = a.start_sec.max(0.0);
        let end = start + a.duration;
        let mut bank_msb = [0u8; 16];
        let mut bank_lsb = [0u8; 16];
        let mut program = [0u8; 16];
        let mut passed = [false; 16];
        let mut map: BTreeMap<u64, Vec<OutMsg>> = BTreeMap::new();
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
                        bank_msb[ch as usize] = value.as_int()
                    }
                    MidiMessage::Controller { controller, value } if controller.as_int() == 32 => {
                        bank_lsb[ch as usize] = value.as_int()
                    }
                    MidiMessage::ProgramChange { program: p } => program[ch as usize] = p.as_int(),
                    _ => {}
                }
                let secs = tick_to_seconds(tick);
                if secs < start || secs >= end {
                    continue;
                }
                let Some(bytes) = parse_midi_bytes(message, ch) else {
                    continue;
                };
                let theory_us = ((secs - start) * 1_000_000.0).round().max(0.0) as u64;
                let Some(msg) = msg_from_bytes(&bytes) else {
                    continue;
                };
                let list = map.entry(theory_us).or_default();
                if !passed[ch as usize] {
                    passed[ch as usize] = true;
                    for setup in [
                        [0xB0 | ch, 0, bank_msb[ch as usize]],
                        [0xB0 | ch, 32, bank_lsb[ch as usize]],
                        [0xC0 | ch, program[ch as usize], 0],
                    ] {
                        if let Some(m) = msg_from_bytes(&setup) {
                            list.push(m);
                        }
                    }
                }
                list.push(msg);
            }
        }
        Ok(map
            .into_iter()
            .map(|(theory_us, messages)| TimelineGroup {
                theory_us,
                messages,
            })
            .collect())
    }

    fn build_timeline(a: &Args) -> Result<Vec<TimelineGroup>, String> {
        match a.scenario.as_str() {
            "fixed" => Ok(build_fixed_timeline(a)),
            "midi" => build_midi_timeline(a),
            other => Err(format!("未知 scenario {other}")),
        }
    }

    #[derive(Clone, Copy, Debug)]
    struct SenderRec {
        seq: u32,
        batch: u32,
        theory_host_us: u64,
        send_host_us: u64,
        kind: u8,
        channel: u8,
        key: u8,
        value: i16,
    }

    fn encode_sender_rec(r: &SenderRec) -> [u8; RECORD_BYTES] {
        let mut b = [0u8; RECORD_BYTES];
        b[0..4].copy_from_slice(&r.seq.to_le_bytes());
        b[4..8].copy_from_slice(&r.batch.to_le_bytes());
        b[8..16].copy_from_slice(&r.theory_host_us.to_le_bytes());
        b[16..24].copy_from_slice(&r.send_host_us.to_le_bytes());
        b[24] = r.kind;
        b[25] = r.channel;
        b[26] = r.key;
        b[28..30].copy_from_slice(&r.value.to_le_bytes());
        b
    }

    fn decode_sender_rec(b: &[u8; RECORD_BYTES]) -> SenderRec {
        SenderRec {
            seq: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            batch: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            theory_host_us: u64::from_le_bytes(b[8..16].try_into().unwrap_or([0; 8])),
            send_host_us: u64::from_le_bytes(b[16..24].try_into().unwrap_or([0; 8])),
            kind: b[24],
            channel: b[25],
            key: b[26],
            value: i16::from_le_bytes([b[28], b[29]]),
        }
    }

    fn write_sender_log(path: &Path, recs: &[SenderRec]) -> Result<(), String> {
        let file = File::create(path).map_err(|e| format!("创建发送日志失败: {e}"))?;
        let mut w = BufWriter::new(file);
        w.write_all(LOG_MAGIC).map_err(|e| e.to_string())?;
        w.write_all(&(recs.len() as u32).to_le_bytes())
            .map_err(|e| e.to_string())?;
        for r in recs {
            w.write_all(&encode_sender_rec(r))
                .map_err(|e| e.to_string())?;
        }
        w.flush().map_err(|e| e.to_string())
    }

    fn read_sender_log(path: &Path) -> Result<Vec<SenderRec>, String> {
        let data = std::fs::read(path).map_err(|e| format!("读取发送日志失败: {e}"))?;
        if data.len() < 8 || &data[..4] != LOG_MAGIC {
            return Err("发送日志格式无效".into());
        }
        let count = u32::from_le_bytes(data[4..8].try_into().unwrap_or([0; 4])) as usize;
        if data.len() < 8 + count * RECORD_BYTES {
            return Err(format!(
                "发送日志截断: 期望 {} 条，文件 {} 字节",
                count,
                data.len()
            ));
        }
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let start = 8 + i * RECORD_BYTES;
            let mut b = [0u8; RECORD_BYTES];
            b.copy_from_slice(&data[start..start + RECORD_BYTES]);
            out.push(decode_sender_rec(&b));
        }
        Ok(out)
    }

    // ───────────────────────── 发送子进程 ─────────────────────────

    fn find_destination(name: &str) -> Result<coremidi::Destination, String> {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(dest) = coremidi::Destinations
                .into_iter()
                .find(|d| d.display_name().as_deref() == Some(name))
            {
                return Ok(dest);
            }
            if Instant::now() > deadline {
                return Err(format!("未发现 CoreMIDI 目的端 {name}"));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_until(deadline: Instant) {
        // macOS 线程睡眠有约 0.5~1ms 的合并延迟；留 3ms 自旋余量保证 A 发送端高精度。
        const SPIN_MARGIN: Duration = Duration::from_millis(8);
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remain = deadline - now;
            if remain > SPIN_MARGIN {
                std::thread::sleep(remain - SPIN_MARGIN);
            } else {
                std::hint::spin_loop();
            }
        }
    }

    fn send_msg(
        output: &coremidi::OutputPort,
        dest: &coremidi::Destination,
        buffer: &mut coremidi::PacketBuffer,
        msg: &OutMsg,
    ) {
        buffer.clear();
        buffer.push_data(0, msg.bytes());
        let _ = output.send(dest, &*buffer);
    }

    fn send_chunk(
        output: &coremidi::OutputPort,
        dest: &coremidi::Destination,
        buffer: &mut coremidi::PacketBuffer,
        msgs: &[OutMsg],
    ) {
        for chunk in msgs.chunks(4096) {
            buffer.clear();
            for msg in chunk {
                buffer.push_data(0, msg.bytes());
            }
            let _ = output.send(dest, &*buffer);
        }
    }

    fn run_sender_child(a: &Args) -> Result<(), String> {
        let timeline = build_timeline(a)?;
        let client = coremidi::Client::new("yinhe-timing-sender").map_err(|e| e.to_string())?;
        let output = client
            .output_port("yinhe-timing-out")
            .map_err(|e| e.to_string())?;
        let dest = find_destination(&a.port)?;
        let mut buffer = coremidi::PacketBuffer::with_capacity(4096 + 256);
        let mut records: Vec<SenderRec> = Vec::new();
        let mut seq = 0u32;

        println!("ready");
        let _ = std::io::stdout().flush();
        let mut go = [0u8; 1];
        std::io::stdin()
            .read_exact(&mut go)
            .map_err(|e| format!("等待启动信号失败: {e}"))?;
        let t0 = Instant::now();
        let start_host_us = host_time_us();

        if a.sender_kind == "a" {
            for (group_idx, group) in timeline.iter().enumerate() {
                let group_idx = group_idx as u32;
                let deadline = t0 + Duration::from_micros(group.theory_us);
                wait_until(deadline);
                let theory_host_us = start_host_us.saturating_add(group.theory_us);
                if group.messages.len() <= 16 {
                    for msg in &group.messages {
                        let send_host_us = host_time_us();
                        send_msg(&output, &dest, &mut buffer, msg);
                        records.push(SenderRec {
                            seq,
                            batch: group_idx,
                            theory_host_us,
                            send_host_us,
                            kind: msg.kind,
                            channel: msg.channel,
                            key: msg.key,
                            value: msg.value,
                        });
                        seq += 1;
                    }
                } else {
                    let send_host_us = host_time_us();
                    send_chunk(&output, &dest, &mut buffer, &group.messages);
                    for msg in &group.messages {
                        records.push(SenderRec {
                            seq,
                            batch: group_idx,
                            theory_host_us,
                            send_host_us,
                            kind: msg.kind,
                            channel: msg.channel,
                            key: msg.key,
                            value: msg.value,
                        });
                        seq += 1;
                    }
                }
            }
        } else {
            // B：模拟 Prelude `glib::timeout_add_local(20ms)`：
            // tick 时 engine.tick() 收集 `due <= now` 的全部事件并立即逐条发送。
            // tick 以固定 20ms 绝对时间轴推进（避免把 OS sleep 粒度漂移混入发送端模型）。
            let tick_us = (a.prelude_tick_ms * 1000.0).round().max(1.0) as u64;
            let mut next = 0usize;
            let mut tick_idx = 0u32;
            loop {
                let tick_wall = t0 + Duration::from_micros(u64::from(tick_idx) * tick_us);
                wait_until(tick_wall);
                let elapsed_us = u64::try_from(t0.elapsed().as_micros()).unwrap_or(u64::MAX);
                let mut first_due = None;
                while next < timeline.len() && timeline[next].theory_us <= elapsed_us {
                    first_due.get_or_insert(next);
                    next += 1;
                }
                if let Some(start_i) = first_due {
                    let batch = tick_idx;
                    for group in &timeline[start_i..next] {
                        let theory_host_us = start_host_us.saturating_add(group.theory_us);
                        if group.messages.len() <= 16 {
                            for msg in &group.messages {
                                let send_host_us = host_time_us();
                                send_msg(&output, &dest, &mut buffer, msg);
                                records.push(SenderRec {
                                    seq,
                                    batch,
                                    theory_host_us,
                                    send_host_us,
                                    kind: msg.kind,
                                    channel: msg.channel,
                                    key: msg.key,
                                    value: msg.value,
                                });
                                seq += 1;
                            }
                        } else {
                            let send_host_us = host_time_us();
                            send_chunk(&output, &dest, &mut buffer, &group.messages);
                            for msg in &group.messages {
                                records.push(SenderRec {
                                    seq,
                                    batch,
                                    theory_host_us,
                                    send_host_us,
                                    kind: msg.kind,
                                    channel: msg.channel,
                                    key: msg.key,
                                    value: msg.value,
                                });
                                seq += 1;
                            }
                        }
                    }
                }
                tick_idx += 1;
                if next >= timeline.len() {
                    break;
                }
            }
        }

        write_sender_log(Path::new(&a.send_log), &records)?;
        println!("done {}", records.len());
        let _ = std::io::stdout().flush();
        Ok(())
    }

    // ───────────────────────── 音色库 / 服务启动 ─────────────────────────

    fn ensure_click_sf(dir: &Path) -> Result<PathBuf, String> {
        let wav = dir.join("click.wav");
        let sfz = dir.join("click.sfz");
        let frames = 240usize;
        let mut left = Vec::with_capacity(frames);
        let mut right = Vec::with_capacity(frames);
        for i in 0..frames {
            let t = i as f32 / SAMPLE_RATE as f32;
            let env = (-t * 650.0).exp();
            let s = 0.7 * env * (2.0 * std::f32::consts::PI * 1000.0 * t).cos();
            left.push(s);
            right.push(s);
        }
        std::fs::write(
            &wav,
            encode_wav_bytes(&left, &right, SAMPLE_RATE).map_err(|e| e.to_string())?,
        )
        .map_err(|e| format!("写入 click.wav 失败: {e}"))?;
        let mut sfz_text = String::new();
        for key in 0..128 {
            sfz_text.push_str(&format!(
                "<region>\nsample=click.wav key={key} pitch_keycenter={key}\n\
                 ampeg_attack=0.0001 ampeg_decay=0.001 ampeg_sustain=100 ampeg_release=0.001\n\
                 loop_mode=no_loop\n"
            ));
        }
        std::fs::write(&sfz, sfz_text).map_err(|e| format!("写入 click.sfz 失败: {e}"))?;
        Ok(sfz)
    }

    fn resolve_soundfont(a: &Args, temp: &Path) -> Result<PathBuf, String> {
        match a.sf.as_str() {
            "click" => ensure_click_sf(temp),
            "" => ensure_click_sf(temp),
            path => {
                let p = PathBuf::from(path);
                if !p.is_file() {
                    return Err(format!("找不到音色库: {}", p.display()));
                }
                Ok(p)
            }
        }
    }

    fn wait_service_running(service: &SoftSynthService, timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        loop {
            let st = service.status();
            if st.state == SoftSynthState::Running && st.rendered_blocks >= 4 {
                return Ok(());
            }
            if st.state == SoftSynthState::Error && st.error.is_some() {
                return Err(format!("软音源错误: {:?}", st.error));
            }
            if Instant::now() > deadline {
                return Err(format!("等待软音源启动超时: {st:?}"));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn getrusage_cpu_rss() -> (f64, f64) {
        unsafe {
            let mut ru: libc::rusage = std::mem::zeroed();
            if libc::getrusage(libc::RUSAGE_SELF, &mut ru) != 0 {
                return (0.0, 0.0);
            }
            let cpu_ms = (ru.ru_utime.tv_sec as f64
                + ru.ru_utime.tv_usec as f64 / 1e6
                + ru.ru_stime.tv_sec as f64
                + ru.ru_stime.tv_usec as f64 / 1e6)
                * 1000.0;
            let rss_mb = if cfg!(target_os = "macos") {
                ru.ru_maxrss as f64 / (1024.0 * 1024.0)
            } else {
                ru.ru_maxrss as f64 / 1024.0
            };
            (cpu_ms, rss_mb)
        }
    }

    // ───────────────────────── 指标计算 ─────────────────────────

    #[derive(Clone, Copy, Debug, Default)]
    struct Stats {
        count: usize,
        p50: f64,
        p95: f64,
        p99: f64,
        max: f64,
    }

    impl Stats {
        fn to_json(self) -> Value {
            json!({
                "count": self.count,
                "p50": self.p50,
                "p95": self.p95,
                "p99": self.p99,
                "max": self.max,
            })
        }
    }

    fn percentile_sorted(a: &[f64], p: f64) -> f64 {
        if a.is_empty() {
            return 0.0;
        }
        let idx = ((a.len() - 1) as f64 * p).round() as usize;
        a[idx.min(a.len() - 1)]
    }

    fn abs_stats(vals: &[f64]) -> Stats {
        let mut a: Vec<f64> = vals.iter().map(|v| v.abs()).collect();
        a.sort_by(f64::total_cmp);
        Stats {
            count: a.len(),
            p50: percentile_sorted(&a, 0.50),
            p95: percentile_sorted(&a, 0.95),
            p99: percentile_sorted(&a, 0.99),
            max: a.last().copied().unwrap_or(0.0),
        }
    }

    fn median(vals: &[f64]) -> f64 {
        if vals.is_empty() {
            return 0.0;
        }
        let mut a = vals.to_vec();
        a.sort_by(f64::total_cmp);
        let n = a.len();
        if n % 2 == 1 {
            a[n / 2]
        } else {
            0.5 * (a[n / 2 - 1] + a[n / 2])
        }
    }

    #[derive(Clone, Debug)]
    struct CompareStats {
        interval_err: Stats,
        phase_residual: Stats,
        cumulative_drift_ms: f64,
        max_abs_drift_ms: f64,
    }

    impl CompareStats {
        fn to_json(&self) -> Value {
            json!({
                "interval_err_ms": self.interval_err.to_json(),
                "phase_residual_ms": self.phase_residual.to_json(),
                "cumulative_drift_ms": self.cumulative_drift_ms,
                "max_abs_drift_ms": self.max_abs_drift_ms,
            })
        }

        fn empty() -> Self {
            Self {
                interval_err: Stats::default(),
                phase_residual: Stats::default(),
                cumulative_drift_ms: 0.0,
                max_abs_drift_ms: 0.0,
            }
        }
    }

    fn compare_series(observed: &[f64], reference: &[f64]) -> CompareStats {
        if observed.len() < 2 || observed.len() != reference.len() {
            return CompareStats::empty();
        }
        let mut interval_errs = Vec::with_capacity(observed.len() - 1);
        for i in 1..observed.len() {
            let obs_d = observed[i] - observed[i - 1];
            let ref_d = reference[i] - reference[i - 1];
            interval_errs.push(obs_d - ref_d);
        }
        let interval_err = abs_stats(&interval_errs);

        // 去掉固定延迟（中位数偏移）后的相位残差 = 节奏抖动。
        let raw_err: Vec<f64> = observed.iter().zip(reference).map(|(o, r)| o - r).collect();
        let fixed_offset_ms = median(&raw_err);
        let residual: Vec<f64> = raw_err.iter().map(|e| e - fixed_offset_ms).collect();
        let phase_residual = abs_stats(&residual);
        let cumulative_drift_ms = (observed[observed.len() - 1] - observed[0])
            - (reference[reference.len() - 1] - reference[0]);
        let drift_series: Vec<f64> = (0..observed.len())
            .map(|i| (observed[i] - observed[0]) - (reference[i] - reference[0]))
            .collect();
        let max_abs_drift_ms = drift_series.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        CompareStats {
            interval_err,
            phase_residual,
            cumulative_drift_ms,
            max_abs_drift_ms,
        }
    }

    fn detect_pcm_onsets(blocks: &[TimingPcmBlock], sample_rate: u32) -> Vec<u64> {
        if blocks.is_empty() {
            return Vec::new();
        }
        let mut peak = 0.0f32;
        for b in blocks {
            for &s in &b.samples {
                peak = peak.max(s.abs());
            }
        }
        if peak <= 1e-7 {
            return Vec::new();
        }
        let threshold = (peak * 0.02).max(1e-5);
        let silence_hold = (sample_rate / 1000).max(1) as u64; // 1ms
        let mut sorted: Vec<&TimingPcmBlock> = blocks.iter().collect();
        sorted.sort_by_key(|b| b.frame_start);
        let mut onsets = Vec::new();
        let mut active = false;
        let mut silent = u64::MAX;
        let mut expected_frame = 0u64;
        for b in sorted {
            let frames = b.samples.len() / 2;
            if expected_frame != 0 && b.frame_start != expected_frame {
                active = false;
                silent = u64::MAX;
            }
            for i in 0..frames {
                let l = b.samples.get(i * 2).copied().unwrap_or(0.0);
                let r = b.samples.get(i * 2 + 1).copied().unwrap_or(0.0);
                let amp = l.abs().max(r.abs());
                if amp > threshold {
                    if !active && silent >= silence_hold {
                        onsets.push(b.frame_start + i as u64);
                    }
                    active = true;
                    silent = 0;
                } else {
                    silent = silent.saturating_add(1);
                    if silent >= silence_hold {
                        active = false;
                    }
                }
            }
            expected_frame = b.frame_start + frames as u64;
        }
        onsets
    }

    #[derive(Clone, Debug)]
    struct UnitTrace {
        theory_host_us: u64,
        send_host_us: Option<u64>,
        arrival_raw_us: Option<u64>,
        requested_frame: Option<i64>,
        scheduled_frame: Option<i64>,
        late_frames: u64,
        pcm_onset_frame: Option<u64>,
    }

    #[derive(Clone, Debug)]
    struct BatchTrace {
        batch: u32,
        send_host_us: u64,
        theory_host_us: u64,
        messages: usize,
    }

    fn batch_traces(sender: &[SenderRec]) -> Vec<BatchTrace> {
        let mut out: Vec<BatchTrace> = Vec::new();
        for r in sender {
            match out.last_mut() {
                Some(last) if last.batch == r.batch => {
                    last.send_host_us = last.send_host_us.min(r.send_host_us);
                    last.theory_host_us = last.theory_host_us.min(r.theory_host_us);
                    last.messages += 1;
                }
                _ => out.push(BatchTrace {
                    batch: r.batch,
                    send_host_us: r.send_host_us,
                    theory_host_us: r.theory_host_us,
                    messages: 1,
                }),
            }
        }
        out
    }

    fn build_service_units(
        sender: &[SenderRec],
        probe: &SoftSynthTimingProbe,
        analysis_unit: &str,
        pcm_onsets: &[u64],
    ) -> Result<(Vec<UnitTrace>, Value), String> {
        let arrivals = probe.arrivals();
        let schedules = probe.schedules();

        let sender_note_ons: Vec<&SenderRec> = sender.iter().filter(|r| r.kind == 1).collect();
        let arrival_note_ons: Vec<_> = arrivals.iter().filter(|r| r.kind == 1).collect();
        let schedule_note_ons: Vec<_> = schedules.iter().filter(|r| r.kind == 1).collect();

        // arrival -> schedule 按 (at_ns, 消息) 精确配对；调度器可能按输出帧重排。
        let mut sched_map: HashMap<(i64, u8, u8, u8, i16), VecDeque<&TimingScheduleRecord>> =
            HashMap::new();
        for s in &schedule_note_ons {
            sched_map
                .entry((s.at_ns, s.kind, s.channel, s.key, s.value))
                .or_default()
                .push_back(*s);
        }

        let matched = sender_note_ons.len().min(arrival_note_ons.len());
        let mut raw_units: Vec<UnitTrace> = Vec::with_capacity(matched);
        let mut content_mismatch = 0usize;
        let mut schedule_missing = 0usize;
        for i in 0..matched {
            let sr = sender_note_ons[i];
            let ar = arrival_note_ons[i];
            if ar.channel != sr.channel || ar.key != sr.key || ar.value != sr.value {
                content_mismatch += 1;
            }
            let sched = sched_map
                .get_mut(&(ar.at_ns, ar.kind, ar.channel, ar.key, ar.value))
                .and_then(VecDeque::pop_front);
            if sched.is_none() {
                schedule_missing += 1;
            }
            raw_units.push(UnitTrace {
                theory_host_us: sr.theory_host_us,
                send_host_us: Some(sr.send_host_us),
                arrival_raw_us: Some(ar.raw_timestamp_us),
                requested_frame: sched.map(|s| s.requested_frame),
                scheduled_frame: sched.map(|s| s.scheduled_frame),
                late_frames: sched.map(|s| s.late_frames).unwrap_or(0),
                pcm_onset_frame: None,
            });
        }

        let mut units = if analysis_unit == "onset_group" {
            // 固定间隔场景按理论起音时刻合组：同时发 N 个音只算一个起音点。
            let mut grouped: BTreeMap<u64, Vec<UnitTrace>> = BTreeMap::new();
            for u in raw_units {
                grouped.entry(u.theory_host_us).or_default().push(u);
            }
            grouped
                .into_iter()
                .map(|(theory, group)| UnitTrace {
                    theory_host_us: theory,
                    send_host_us: group.iter().filter_map(|u| u.send_host_us).min(),
                    arrival_raw_us: group.iter().filter_map(|u| u.arrival_raw_us).min(),
                    requested_frame: group.iter().filter_map(|u| u.requested_frame).min(),
                    scheduled_frame: group.iter().filter_map(|u| u.scheduled_frame).min(),
                    late_frames: group.iter().map(|u| u.late_frames).max().unwrap_or(0),
                    pcm_onset_frame: None,
                })
                .collect()
        } else {
            raw_units.sort_by_key(|u| u.theory_host_us);
            raw_units
        };

        let mut pcm_onset_groups = 0usize;
        if analysis_unit == "onset_group" {
            // 同一批发送的多个音符共享同一个 PCM 起音冲激：按调度帧（48 帧容差）
            // 把同时发声的单元归为一组，再按顺序与 PCM 起音配对。
            let mut timed: Vec<(i64, usize)> = units
                .iter()
                .enumerate()
                .filter_map(|(i, u)| Some((u.scheduled_frame?, i)))
                .collect();
            timed.sort_by_key(|(f, _)| *f);
            let mut groups: Vec<(i64, Vec<usize>)> = Vec::new();
            for (frame, idx) in timed {
                match groups.last_mut() {
                    Some((last_frame, indices)) if (frame - *last_frame).abs() <= 48 => {
                        indices.push(idx);
                    }
                    _ => groups.push((frame, vec![idx])),
                }
            }
            pcm_onset_groups = groups.len();
            for ((_frame, indices), onset) in groups.iter().zip(pcm_onsets.iter()) {
                for &idx in indices {
                    units[idx].pcm_onset_frame = Some(*onset);
                }
            }
        }

        let info = json!({
            "sender_note_ons": sender_note_ons.len(),
            "arrival_note_ons": arrival_note_ons.len(),
            "schedule_note_ons": schedule_note_ons.len(),
            "units": units.len(),
            "pcm_onset_groups": pcm_onset_groups,
            "content_mismatch": content_mismatch,
            "schedule_missing": schedule_missing,
        });
        Ok((units, info))
    }

    // ───────────────────────── 结果分析（真实实现） ─────────────────────────

    #[allow(clippy::too_many_arguments)] // 基准汇总函数集中拼接所有指标
    fn analyze(
        units: &[UnitTrace],
        sample_rate: u32,
        sender: &[SenderRec],
        renders: &[yinhe_audio::TimingRenderRecord],
        pcm_onsets: &[u64],
        service_status: Option<&yinhe_audio::SoftSynthStatus>,
        cpu_ms: f64,
        load_ms: f64,
    ) -> Value {
        let n = units.len();
        let theory: Vec<f64> = units
            .iter()
            .map(|u| (u.theory_host_us - units[0].theory_host_us) as f64 / 1000.0)
            .collect();
        let frame_ms = |f: u64| -> f64 { (f as f64 / f64::from(sample_rate.max(1))) * 1000.0 };
        let signed_frame_ms =
            |f: i64| -> f64 { (f as f64 / f64::from(sample_rate.max(1))) * 1000.0 };
        let compare = |get: &dyn Fn(&UnitTrace) -> Option<f64>| -> CompareStats {
            let mut obs = Vec::new();
            let mut th = Vec::new();
            for u in units {
                if let Some(v) = get(u) {
                    obs.push(v);
                    th.push((u.theory_host_us - units[0].theory_host_us) as f64 / 1000.0);
                }
            }
            compare_series(&obs, &th)
        };

        // 同一序列分别与理论时间、发送实际时间比较（用于区分发送端 vs Yinhe）。
        let sender_vs_theory = compare(&|u| u.send_host_us.map(|v| v as f64 / 1000.0));
        let arrival_vs_theory = compare(&|u| u.arrival_raw_us.map(|v| v as f64 / 1000.0));
        let arrival_vs_sender = {
            let pairs: Vec<(f64, f64)> = units
                .iter()
                .filter_map(|u| {
                    Some((
                        u.arrival_raw_us? as f64 / 1000.0,
                        u.send_host_us? as f64 / 1000.0,
                    ))
                })
                .collect();
            let obs: Vec<f64> = pairs.iter().map(|p| p.0).collect();
            let refs: Vec<f64> = pairs.iter().map(|p| p.1).collect();
            compare_series(&obs, &refs)
        };
        let coremidi_latency: Vec<f64> = units
            .iter()
            .filter_map(|u| Some((u.arrival_raw_us? as f64 - u.send_host_us? as f64) / 1000.0))
            .collect();
        let coremidi_latency_med = median(&coremidi_latency);

        // 输出帧（调度）与理论/发送时间。输出帧时间轴与主机时钟无固定零点，比较时去中位数偏移。
        let sched_vs_theory = compare(&|u| u.scheduled_frame.map(|f| frame_ms(f.max(0) as u64)));
        let sched_vs_sender = {
            let pairs: Vec<(f64, f64)> = units
                .iter()
                .filter_map(|u| {
                    Some((
                        frame_ms(u.scheduled_frame?.max(0) as u64),
                        u.send_host_us? as f64 / 1000.0,
                    ))
                })
                .collect();
            compare_series(
                &pairs.iter().map(|p| p.0).collect::<Vec<_>>(),
                &pairs.iter().map(|p| p.1).collect::<Vec<_>>(),
            )
        };

        let pcm_vs_sched: Vec<f64> = units
            .iter()
            .filter_map(|u| {
                let p = u.pcm_onset_frame? as f64;
                let s = u.scheduled_frame?.max(0) as f64;
                Some((p - s) / f64::from(sample_rate.max(1)) * 1000.0)
            })
            .collect();
        let pcm_vs_sched_stats = abs_stats(&pcm_vs_sched);
        let pcm_sched_signed_med = median(&pcm_vs_sched);

        let pcm_vs_theory = compare(&|u| u.pcm_onset_frame.map(frame_ms));
        let pcm_vs_sender = {
            let pairs: Vec<(f64, f64)> = units
                .iter()
                .filter_map(|u| {
                    Some((
                        frame_ms(u.pcm_onset_frame?),
                        u.send_host_us? as f64 / 1000.0,
                    ))
                })
                .collect();
            compare_series(
                &pairs.iter().map(|p| p.0).collect::<Vec<_>>(),
                &pairs.iter().map(|p| p.1).collect::<Vec<_>>(),
            )
        };

        // 固定延迟：相对事件自身时间映射出的 requested_frame 的额外输出延迟。
        let sched_latency: Vec<f64> = units
            .iter()
            .filter_map(|u| {
                let s = u.scheduled_frame?;
                let r = u.requested_frame?;
                Some(signed_frame_ms(s - r))
            })
            .collect();
        let pcm_latency: Vec<f64> = units
            .iter()
            .filter_map(|u| {
                let p = u.pcm_onset_frame? as i64;
                let r = u.requested_frame?;
                Some(signed_frame_ms(p - r))
            })
            .collect();
        let late_frames: Vec<f64> = units.iter().map(|u| u.late_frames as f64).collect();

        let batches = batch_traces(sender);
        let batch_send: Vec<f64> = batches
            .iter()
            .map(|b| (b.send_host_us.saturating_sub(batches[0].send_host_us)) as f64 / 1000.0)
            .collect();
        let batch_theory: Vec<f64> = batches
            .iter()
            .map(|b| (b.theory_host_us.saturating_sub(batches[0].theory_host_us)) as f64 / 1000.0)
            .collect();
        let batch_vs_theory = compare_series(&batch_send, &batch_theory);

        // 渲染块统计
        let mut render_ms: Vec<f64> = renders.iter().map(|r| r.render_ns as f64 / 1e6).collect();
        let render_stats = abs_stats(&render_ms);
        render_ms.sort_by(f64::total_cmp);
        let deadline_ms = BLOCK_FRAMES as f64 / f64::from(sample_rate) * 1000.0;
        let missed = render_ms.iter().filter(|&&v| v > deadline_ms).count();
        let mut occupied: Vec<f64> = renders
            .iter()
            .map(|r| f64::from(r.occupied_frames))
            .collect();
        occupied.sort_by(f64::total_cmp);
        let occupied_p50 = percentile_sorted(&occupied, 0.5);
        let occupied_max = occupied.last().copied().unwrap_or(0.0);

        let fixed_input_ms = service_status
            .map(|st| st.input_latency_frames as f64 / f64::from(st.sample_rate.max(1)) * 1000.0)
            .unwrap_or(0.0);
        let pcm_onset_delay_ms = pcm_sched_signed_med;
        let mut obj = json!({
            "units": n,
            "fixed_latency": {
                "input_compensation_frames": service_status.map(|st| st.input_latency_frames),
                "input_compensation_ms": fixed_input_ms,
                "pcm_onset_delay_ms": pcm_onset_delay_ms,
                "total_input_to_pcm_ms": fixed_input_ms + pcm_onset_delay_ms.max(0.0),
            },
            "theory_span_ms": theory.last().copied().unwrap_or(0.0) - theory.first().copied().unwrap_or(0.0),
            "scheduler": {
                "sched_vs_theory": sched_vs_theory.to_json(),
                "sched_vs_sender": sched_vs_sender.to_json(),
                "late_frames_max": late_frames.iter().copied().fold(0.0f64, f64::max),
                "late_frames_total": late_frames.iter().sum::<f64>(),
                "latency_vs_requested_ms": {
                    "median": median(&sched_latency),
                    "stats": abs_stats(&sched_latency).to_json(),
                },
            },
            "coremidi": {
                "sender_vs_theory": sender_vs_theory.to_json(),
                "arrival_vs_theory": arrival_vs_theory.to_json(),
                "arrival_vs_sender": arrival_vs_sender.to_json(),
                "latency_vs_sender_ms_median": coremidi_latency_med,
            },
            "pcm": {
                "detected_onsets": pcm_onsets.len(),
                "attached_onsets": units.iter().filter(|u| u.pcm_onset_frame.is_some()).count(),
                "onset_vs_scheduled_ms": {
                    "median_signed": pcm_sched_signed_med,
                    "stats": pcm_vs_sched_stats.to_json(),
                },
                "onset_vs_theory": pcm_vs_theory.to_json(),
                "onset_vs_sender": pcm_vs_sender.to_json(),
                "latency_vs_requested_ms": {
                    "median": median(&pcm_latency),
                    "stats": abs_stats(&pcm_latency).to_json(),
                },
            },
            "sender_batches": {
                "count": batches.len(),
                "batch_vs_theory": batch_vs_theory.to_json(),
                "messages_per_batch_max": batches.iter().map(|b| b.messages).max().unwrap_or(0),
            },
            "render": {
                "blocks": renders.len(),
                "block_ms_deadline": deadline_ms,
                "render_ms": render_stats.to_json(),
                "missed_blocks": missed,
                "occupied_frames_p50": occupied_p50,
                "occupied_frames_max": occupied_max,
                "prerender_target_frames": TARGET_FRAMES,
                "cpu_ms": cpu_ms,
                "load_ms": load_ms,
            },
        });
        if let Some(st) = service_status {
            obj["service"] = json!({
                "state": format!("{:?}", st.state),
                "sample_rate": st.sample_rate,
                "received_events": st.received_events,
                "scheduled_events": st.scheduled_events,
                "late_events": st.late_events,
                "late_max_frames": st.late_max_frames,
                "pending_peak": st.pending_peak,
                "active_voices": st.active_voices,
                "effective_voice_budget": st.effective_voice_budget,
                "queue_capacity": st.queue_capacity,
                "queue_occupancy": st.queue_occupancy,
                "queue_peak": st.queue_peak,
                "dropped_total": st.dropped_total,
                "overflow_count": st.overflow_count,
                "panic_count": st.panic_count,
                "underrun_frames": st.underrun_frames,
                "underrun_callbacks": st.underrun_callbacks,
                "rendered_blocks": st.rendered_blocks,
                "input_latency_frames": st.input_latency_frames,
                "output_callback_frames": st.output_callback_frames,
                "output_playback_delay_frames": st.output_playback_delay_frames,
                "output_peak_max": st.output_peak_max,
                "clean": st.is_clean(),
                "error": st.error,
            });
        }
        obj
    }

    // ───────────────────────── 父进程：服务测量 ─────────────────────────

    fn run_service_measurement(a: &Args) -> Result<Value, String> {
        let temp = std::env::temp_dir().join(format!(
            "yinhe-soft-synth-timing-{}-{}",
            std::process::id(),
            host_time_us()
        ));
        std::fs::create_dir_all(&temp).map_err(|e| e.to_string())?;
        let sf_path = resolve_soundfont(a, &temp)?;
        let port = if a.port.is_empty() {
            format!(
                "Yinhe Timing {} {}",
                std::process::id(),
                host_time_us() % 100_000
            )
        } else {
            a.port.clone()
        };
        let log_path = temp.join("sender.bin");
        let mode = match a.output.as_str() {
            "null" => SoftSynthOutputMode::Null,
            "device" => SoftSynthOutputMode::SystemDefault,
            other => return Err(format!("未知 output {other}")),
        };
        let config = SoftSynthConfig {
            port_name: port.clone(),
            soundfont_paths: vec![sf_path.clone()],
            master_volume: a.volume.clamp(0.0, 1.0),
            max_voices: a.max_voices.max(1),
            key_voice_limit: (a.per_key > 0).then_some(a.per_key),
            adaptive_budget: a.adaptive,
            interpolation: Interpolation::Linear.code(),
        };
        let probe = SoftSynthTimingProbe::new();
        let load_start = Instant::now();
        let mut service =
            SoftSynthService::start_with_output_and_probe(config, mode, Some(probe.clone()))?;
        wait_service_running(&service, Duration::from_secs(15))?;
        let load_ms = load_start.elapsed().as_secs_f64() * 1000.0;
        // 预热后清空探针，避免启动阶段空白块污染统计。
        std::thread::sleep(Duration::from_millis(80));
        probe.clear();

        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut child_cmd = Command::new(&exe);
        child_cmd
            .arg("--sender-child")
            .arg("--sender-kind")
            .arg(&a.sender_kind)
            .arg("--scenario")
            .arg(&a.scenario)
            .arg("--interval-ms")
            .arg(a.interval_ms.to_string())
            .arg("--duration")
            .arg(a.duration.to_string())
            .arg("--notes-per-event")
            .arg(a.notes_per_event.to_string())
            .arg("--gate-ms")
            .arg(a.gate_ms.to_string())
            .arg("--prelude-tick-ms")
            .arg(a.prelude_tick_ms.to_string())
            .arg("--midi")
            .arg(&a.midi)
            .arg("--start-sec")
            .arg(a.start_sec.to_string())
            .arg("--port")
            .arg(&port)
            .arg("--send-log")
            .arg(&log_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut child = child_cmd
            .spawn()
            .map_err(|e| format!("启动发送子进程失败: {e}"))?;
        let mut stdout = BufReader::new(child.stdout.take().ok_or("缺少子进程 stdout")?);
        let mut ready = String::new();
        stdout
            .read_line(&mut ready)
            .map_err(|e| format!("读取子进程就绪失败: {e}"))?;
        if ready.trim() != "ready" {
            return Err(format!("发送子进程未就绪: {ready:?}"));
        }
        let (cpu_start, _) = getrusage_cpu_rss();
        {
            let mut stdin = child.stdin.take().ok_or("缺少子进程 stdin")?;
            stdin.write_all(b"g").map_err(|e| e.to_string())?;
            stdin.flush().map_err(|e| e.to_string())?;
        }
        // 读取 "done" 行；此时子进程已发送完并写完日志，服务仍在持续渲染尾音。
        let mut done_line = String::new();
        loop {
            done_line.clear();
            let n = stdout
                .read_line(&mut done_line)
                .map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("发送子进程提前退出".into());
            }
            if done_line.trim_start().starts_with("done") {
                break;
            }
        }
        let _ = child.wait();
        std::thread::sleep(Duration::from_millis(280));
        let status = service.status();
        let renders = probe.render_blocks();
        let pcm_blocks = probe.pcm_blocks();
        let (cpu_end, rss_mb) = getrusage_cpu_rss();
        let cpu_ms = (cpu_end - cpu_start).max(0.0);
        service.stop();
        let sender = read_sender_log(&log_path)?;
        let analysis_unit = if a.scenario == "fixed" {
            "onset_group"
        } else {
            "note_on"
        };
        let pcm_onsets = detect_pcm_onsets(&pcm_blocks, status.sample_rate.max(SAMPLE_RATE));
        let (units, matching) = build_service_units(&sender, &probe, analysis_unit, &pcm_onsets)?;
        if units.is_empty() {
            return Err("没有收到任何 NoteOn，无法计算时序指标".into());
        }
        let metrics = analyze(
            &units,
            status.sample_rate.max(SAMPLE_RATE),
            &sender,
            &renders,
            &pcm_onsets,
            Some(&status),
            cpu_ms,
            load_ms,
        );
        let report = json!({
            "label": a.label,
            "kind": "service",
            "scenario": a.scenario,
            "sender_kind": a.sender_kind,
            "interval_ms": a.interval_ms,
            "duration_s": a.duration,
            "notes_per_event": a.notes_per_event,
            "prelude_tick_ms": a.prelude_tick_ms,
            "output": a.output,
            "sf": sf_path.to_string_lossy(),
            "volume": a.volume,
            "max_voices": a.max_voices,
            "per_key": a.per_key,
            "adaptive": a.adaptive,
            "analysis_unit": analysis_unit,
            "matching": matching,
            "metrics": metrics,
            "rss_mb": rss_mb,
        });
        let _ = std::fs::remove_dir_all(&temp);
        Ok(report)
    }

    // ───────────────────────── D：引擎内部参考 ─────────────────────────

    fn run_internal_reference(a: &Args) -> Result<Value, String> {
        if a.scenario != "fixed" {
            return Err("--internal-ref 目前仅支持 --scenario fixed".into());
        }
        let temp = std::env::temp_dir().join(format!(
            "yinhe-soft-synth-ref-{}-{}",
            std::process::id(),
            host_time_us()
        ));
        std::fs::create_dir_all(&temp).map_err(|e| e.to_string())?;
        let sf_path = resolve_soundfont(a, &temp)?;
        let timeline = build_fixed_timeline(a);
        let mut sender: Vec<SenderRec> = Vec::new();
        let mut units: Vec<UnitTrace> = Vec::new();
        let base = Instant::now();
        let mut seq = 0u32;
        for (idx, group) in timeline.iter().enumerate() {
            for msg in &group.messages {
                if msg.kind == 1 {
                    sender.push(SenderRec {
                        seq,
                        batch: idx as u32,
                        theory_host_us: group.theory_us,
                        send_host_us: group.theory_us,
                        kind: msg.kind,
                        channel: msg.channel,
                        key: msg.key,
                        value: msg.value,
                    });
                    seq += 1;
                }
            }
        }
        let probe = SoftSynthTimingProbe::new();
        let mut synth = LiveSynth::new(SAMPLE_RATE, Interpolation::Linear.code(), None);
        let load_start = Instant::now();
        synth
            .load_soundfonts(std::slice::from_ref(&sf_path))
            .map_err(|e| format!("加载音色库失败: {e}"))?;
        let load_ms = load_start.elapsed().as_secs_f64() * 1000.0;
        synth.set_max_voices(a.max_voices.max(1));
        synth.set_key_voice_limit((a.per_key > 0).then_some(a.per_key));
        synth.set_adaptive_budget(a.adaptive);
        synth.set_timing_probe(Some(probe.clone()));
        let (mut tx, rx) = midi_live_queue(65_536);
        synth.attach_input_queue(rx);
        for group in &timeline {
            let at = base + Duration::from_micros(group.theory_us);
            for msg in &group.messages {
                let message = match msg.kind {
                    1 => MidiInputMessage::NoteOn {
                        channel: msg.channel,
                        key: msg.key,
                        velocity: msg.value as u8,
                    },
                    2 => MidiInputMessage::NoteOff {
                        channel: msg.channel,
                        key: msg.key,
                    },
                    _ => continue,
                };
                tx.send(TimedLiveMidiMessage { at, message });
            }
        }
        let duration_us = (a.duration * 1_000_000.0).round() as u64;
        let tail_us = 300_000u64;
        let total_frames =
            ((duration_us + tail_us) as f64 * f64::from(SAMPLE_RATE) / 1e6).ceil() as u64;
        let blocks = (total_frames as usize).div_ceil(BLOCK_FRAMES);
        let anchor = OutputClockAnchor {
            instant: base,
            frame: 0,
            sample_rate: SAMPLE_RATE,
        };
        let mut pcm_blocks: Vec<TimingPcmBlock> = Vec::with_capacity(blocks);
        let mut renders: Vec<yinhe_audio::TimingRenderRecord> = Vec::with_capacity(blocks);
        let cpu_start = getrusage_cpu_rss().0;
        for b in 0..blocks {
            let block_frame = (b * BLOCK_FRAMES) as u64;
            synth.set_block_clock(LiveBlockClock {
                anchor,
                block_frame,
                frames: BLOCK_FRAMES as u32,
            });
            let mut l = vec![0.0f32; BLOCK_FRAMES];
            let mut r = vec![0.0f32; BLOCK_FRAMES];
            let t0 = Instant::now();
            let _ = synth.render_block(BLOCK_FRAMES, &mut l, &mut r, 1.0);
            let render_ns = t0.elapsed().as_nanos() as u64;
            let mut interleaved = Vec::with_capacity(BLOCK_FRAMES * 2);
            for i in 0..BLOCK_FRAMES {
                interleaved.push(l[i]);
                interleaved.push(r[i]);
            }
            pcm_blocks.push(TimingPcmBlock {
                frame_start: block_frame,
                frames: BLOCK_FRAMES as u32,
                samples: interleaved,
            });
            renders.push(yinhe_audio::TimingRenderRecord {
                block_frame,
                frames: BLOCK_FRAMES as u32,
                render_ns,
                occupied_frames: 0,
                headroom: 1.0,
            });
        }
        let cpu_ms = (getrusage_cpu_rss().0 - cpu_start).max(0.0);
        let schedules = probe.schedules();
        let schedule_note_ons: Vec<_> = schedules.iter().filter(|s| s.kind == 1).collect();
        let pcm_onsets = detect_pcm_onsets(&pcm_blocks, SAMPLE_RATE);
        // 固定间隔且所有 NoteOn 恰好按组发出；按 at_ns 分组聚合调度帧。
        let mut group_list: Vec<(i64, Vec<&TimingScheduleRecord>)> = {
            let mut m: BTreeMap<i64, Vec<&TimingScheduleRecord>> = BTreeMap::new();
            for s in &schedule_note_ons {
                m.entry(s.at_ns).or_default().push(s);
            }
            m.into_iter().collect()
        };
        group_list.sort_by_key(|(at, _)| *at);
        let theory_groups: Vec<u64> = timeline
            .iter()
            .filter(|g| g.messages.iter().any(|m| m.kind == 1))
            .map(|g| g.theory_us)
            .collect();
        for (idx, (_at, scheds)) in group_list.iter().enumerate() {
            let theory_us = theory_groups.get(idx).copied().unwrap_or(0);
            let pcm_onset = pcm_onsets.get(idx).copied();
            units.push(UnitTrace {
                theory_host_us: theory_us,
                send_host_us: None,
                arrival_raw_us: None,
                requested_frame: scheds.iter().map(|s| s.requested_frame).min(),
                scheduled_frame: scheds.iter().map(|s| s.scheduled_frame).min(),
                late_frames: scheds.iter().map(|s| s.late_frames).max().unwrap_or(0),
                pcm_onset_frame: pcm_onset,
            });
        }
        let metrics = analyze(
            &units,
            SAMPLE_RATE,
            &sender,
            &renders,
            &pcm_onsets,
            None,
            cpu_ms,
            load_ms,
        );
        let report = json!({
            "label": a.label,
            "kind": "internal_ref",
            "scenario": "fixed",
            "interval_ms": a.interval_ms,
            "duration_s": a.duration,
            "notes_per_event": a.notes_per_event,
            "sf": sf_path.to_string_lossy(),
            "analysis_unit": "onset_group",
            "matching": {
                "schedule_note_ons": schedule_note_ons.len(),
                "units": units.len(),
            },
            "metrics": metrics,
        });
        let _ = std::fs::remove_dir_all(&temp);
        Ok(report)
    }

    // ───────────────────────── C：独立监听器 ─────────────────────────

    #[derive(Clone, Copy)]
    struct ListenerRecord {
        raw_timestamp_us: u64,
        at_ns: i64,
        kind: u8,
    }

    fn run_listener(a: &Args) -> Result<Value, String> {
        let port_name = if a.port.is_empty() {
            "Yinhe Timing Probe".to_string()
        } else {
            a.port.clone()
        };
        let epoch = Instant::now();
        let records: Arc<Mutex<Vec<ListenerRecord>>> = Arc::new(Mutex::new(Vec::new()));
        let rec_cb = Arc::clone(&records);
        let _input =
            MidiInputStream::open_virtual_live(&port_name, move |item: &TimedMidiEvent| {
                let kind = match &item.event {
                    MidiEvent::NoteOn { .. } => 1u8,
                    MidiEvent::NoteOff { .. } => 2,
                    MidiEvent::ControlChange { .. } => 3,
                    _ => return,
                };
                let at_ns = if item.instant >= epoch {
                    item.instant
                        .duration_since(epoch)
                        .as_nanos()
                        .min(i64::MAX as u128) as i64
                } else {
                    -(epoch
                        .duration_since(item.instant)
                        .as_nanos()
                        .min(i64::MAX as u128) as i64)
                };
                rec_cb
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(ListenerRecord {
                        raw_timestamp_us: item.timestamp_us,
                        at_ns,
                        kind,
                    });
            })
            .map_err(|e| format!("创建监听虚拟目的端 \"{port_name}\" 失败: {e}"))?;
        println!("ready");
        let _ = std::io::stdout().flush();
        std::thread::sleep(Duration::from_secs_f64(a.listen_duration.max(0.1)));
        let recs = records.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let note_ons: Vec<_> = recs.iter().filter(|r| r.kind == 1).collect();
        let raw_ts: Vec<u64> = note_ons.iter().map(|r| r.raw_timestamp_us).collect();
        let at_ns: Vec<i64> = note_ons.iter().map(|r| r.at_ns).collect();
        let intervals = |vals: &[f64]| -> Value {
            if vals.len() < 2 {
                return Stats::default().to_json();
            }
            let d: Vec<f64> = vals.windows(2).map(|w| w[1] - w[0]).collect();
            let mut abs = d.clone();
            for v in &mut abs {
                *v = v.abs();
            }
            let mut sorted = abs;
            sorted.sort_by(f64::total_cmp);
            let st = Stats {
                count: sorted.len(),
                p50: percentile_sorted(&sorted, 0.5),
                p95: percentile_sorted(&sorted, 0.95),
                p99: percentile_sorted(&sorted, 0.99),
                max: sorted.last().copied().unwrap_or(0.0),
            };
            let median_iv = median(&d);
            let mut obj = st.to_json();
            if let Some(map) = obj.as_object_mut() {
                map.insert("median_signed_ms".into(), json!(median_iv));
                map.insert(
                    "negative_count".into(),
                    json!(d.iter().filter(|v| **v < 0.0).count()),
                );
            }
            obj
        };
        let raw_ms: Vec<f64> = raw_ts.iter().map(|v| *v as f64 / 1000.0).collect();
        let mapped_ms: Vec<f64> = at_ns.iter().map(|v| *v as f64 / 1e6).collect();
        let drift_ms = if raw_ms.len() >= 2 {
            (raw_ms.last().unwrap() - raw_ms.first().unwrap())
                - (mapped_ms.last().unwrap() - mapped_ms.first().unwrap())
        } else {
            0.0
        };
        Ok(json!({
            "kind": "listener",
            "port": port_name,
            "duration_s": a.listen_duration,
            "total_channel_events": recs.len(),
            "note_on_count": note_ons.len(),
            "raw_interval_ms": intervals(&raw_ms),
            "mapped_interval_ms": intervals(&mapped_ms),
            "raw_vs_mapped_span_drift_ms": drift_ms,
            "first_raw_timestamp_us": raw_ts.first().copied(),
            "last_raw_timestamp_us": raw_ts.last().copied(),
        }))
    }

    fn run_parent(a: &Args) -> Result<Value, String> {
        if a.listen {
            run_listener(a)
        } else if a.internal_ref {
            run_internal_reference(a)
        } else {
            run_service_measurement(a)
        }
    }

    pub fn main() {
        #[cfg(feature = "tracy")]
        let _tracy = tracy_client::Client::start();
        let a = match parse_args() {
            Ok(a) => a,
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(2);
            }
        };
        if a.sender_child {
            if let Err(e) = run_sender_child(&a) {
                eprintln!("错误: {e}");
                std::process::exit(2);
            }
            return;
        }
        match run_parent(&a) {
            Ok(v) => println!(
                "{}",
                serde_json::to_string(&v).unwrap_or_else(|_| "{}".into())
            ),
            Err(e) => {
                eprintln!("错误: {e}");
                std::process::exit(2);
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn main() {
    imp::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("soft_synth_timing 仅支持 macOS CoreMIDI/CoreAudio");
    std::process::exit(2);
}
