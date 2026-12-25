//! macOS CoreMIDI 吞吐基准（虚拟 MIDI 源 → 虚拟 MIDI 目标）。
//!
//! 用法（release 构建）：
//!   cargo run --release -p yinhe-midi-io --example coremidi_bench -- <路径> [选项]
//!
//! 路径：
//!   inproc       进程内 parse_event + rtrb 队列基线（不走 CoreMIDI）
//!   midir        midir 虚拟源逐条 MIDI send → MidiInputStream（midir → 无锁队列）
//!   raw          原生 CoreMIDI：PacketBuffer 批量 send → PacketList 回调内批量解析
//!   xproc-raw    跨进程：子进程原生 CoreMIDI PacketBuffer 批量 send → 父进程虚拟目标回调
//!   xproc-midir  跨进程：子进程 midir 逐条 send → 父进程虚拟目标回调
//!
//! 选项：
//!   --mode max|paced    最大吞吐（默认）或按目标速率限速
//!   --messages N        max 模式发送消息数（默认 2000000）
//!   --seconds S         paced 模式时长（默认 2）
//!   --rate R            paced 模式目标消息速率（条/秒，默认 100000）
//!   --batch N           raw 模式每次 send 打包的消息数（默认 64；midir/inproc 固定 1）
//!   --latency           记录 send→接收延迟样本（paced 默认开启）
//!   --no-latency        关闭延迟记录

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use yinhe_midi_io::{MidiEvent, MidiInputStream, parse_event};

const MAX_LATENCY_SAMPLES: usize = 1 << 22;
const SEND_TIME_RING: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Path {
    Inproc,
    Midir,
    Raw,
    XprocRaw,
    XprocMidir,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Max,
    Paced,
}

struct Args {
    path: Path,
    mode: Mode,
    messages: u64,
    seconds: f64,
    rate: f64,
    batch: usize,
    latency: bool,
}

fn next_value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next().ok_or_else(|| format!("{flag} 缺少参数值"))
}

impl Args {
    fn parse() -> Result<Self, String> {
        let mut args = std::env::args().skip(1);
        let Some(first) = args.next() else {
            return Err(Self::usage());
        };
        let path = match first.as_str() {
            "inproc" => Path::Inproc,
            "midir" => Path::Midir,
            "raw" => Path::Raw,
            "xproc-raw" => Path::XprocRaw,
            "xproc-midir" => Path::XprocMidir,
            "help" | "--help" | "-h" => return Err(Self::usage()),
            other => return Err(format!("未知路径 {other}\n\n{}", Self::usage())),
        };
        let mut out = Args {
            path,
            mode: Mode::Max,
            messages: 2_000_000,
            seconds: 2.0,
            rate: 100_000.0,
            batch: 64,
            latency: false,
        };
        let mut latency_set = false;
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--mode" => {
                    out.mode = match next_value(&mut args, &arg)?.as_str() {
                        "max" => Mode::Max,
                        "paced" => Mode::Paced,
                        other => return Err(format!("未知 mode {other}")),
                    };
                }
                "--messages" => {
                    out.messages = next_value(&mut args, &arg)?
                        .parse()
                        .map_err(|_| "messages 必须是整数")?;
                    out.mode = Mode::Max;
                }
                "--seconds" => {
                    out.seconds = next_value(&mut args, &arg)?
                        .parse()
                        .map_err(|_| "seconds 必须是数字")?;
                    out.mode = Mode::Paced;
                }
                "--rate" => {
                    out.rate = next_value(&mut args, &arg)?
                        .parse()
                        .map_err(|_| "rate 必须是数字")?;
                    out.mode = Mode::Paced;
                }
                "--batch" => {
                    out.batch = next_value(&mut args, &arg)?
                        .parse()
                        .map_err(|_| "batch 必须是正整数")?;
                }
                "--latency" => {
                    out.latency = true;
                    latency_set = true;
                }
                "--no-latency" => {
                    out.latency = false;
                    latency_set = true;
                }
                other => return Err(format!("未知选项 {other}\n\n{}", Self::usage())),
            }
        }
        if out.mode == Mode::Paced && !latency_set {
            out.latency = true;
        }
        if !matches!(out.path, Path::Raw | Path::XprocRaw) {
            out.batch = 1;
        }
        if matches!(out.path, Path::XprocRaw | Path::XprocMidir) && out.mode == Mode::Paced {
            return Err("xproc 路径仅支持 max 模式".into());
        }
        if out.batch == 0
            || !out.rate.is_finite()
            || out.rate <= 0.0
            || !out.seconds.is_finite()
            || out.seconds <= 0.0
            || out.messages == 0
        {
            return Err("batch/rate/seconds/messages 必须为正".into());
        }
        Ok(out)
    }

    fn usage() -> String {
        "用法: coremidi_bench <inproc|midir|raw|xproc-raw|xproc-midir> [--mode max|paced] [--messages N] [--seconds S] [--rate R] [--batch N] [--latency|--no-latency]".into()
    }
}

/// 生成交替 NoteOn/NoteOff 的 3 字节通道消息（key 轮转 0..127）。
#[inline]
fn message_for(seq: u64) -> [u8; 3] {
    let key = (seq % 128) as u8;
    let velocity = 1 + (seq % 127) as u8;
    if seq & 1 == 0 {
        [0x90, key, velocity]
    } else {
        [0x80, key, 0]
    }
}

/// 解析一个 CoreMIDI PacketList：返回 (消息数, 解析失败数)。
/// 一个 Packet 的 data 可能拼接多条消息（批量发送时 CoreMIDI 会合并）。
fn parse_packet_list(packets: &coremidi::PacketList) -> (u64, u64) {
    let mut count = 0u64;
    let mut failed = 0u64;
    for packet in packets.iter() {
        let data = packet.data();
        let mut i = 0usize;
        while i < data.len() {
            let status = data[i];
            if status & 0x80 == 0 {
                i += 1;
                continue;
            }
            let len = match status & 0xF0 {
                0x80 | 0x90 | 0xA0 | 0xB0 | 0xE0 => 3usize,
                0xC0 | 0xD0 => 2,
                _ => break,
            };
            if i + len > data.len() {
                break;
            }
            if parse_event(&data[i..i + len]).is_none() {
                failed += 1;
            }
            count += 1;
            i += len;
        }
    }
    (count, failed)
}

/// 延迟样本的无锁定长槽：回调内只做原子写，结束后统一聚合。
struct LatencySamples {
    slots: Vec<AtomicU32>,
    next: AtomicUsize,
    overflow: AtomicU64,
}

impl LatencySamples {
    fn new(capacity: usize) -> Self {
        Self {
            slots: (0..capacity).map(|_| AtomicU32::new(0)).collect(),
            next: AtomicUsize::new(0),
            overflow: AtomicU64::new(0),
        }
    }

    #[inline]
    fn record(&self, us: u32) {
        let idx = self.next.fetch_add(1, Ordering::Relaxed);
        if let Some(slot) = self.slots.get(idx) {
            slot.store(us.max(1), Ordering::Relaxed);
        } else {
            self.overflow.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn merge(&self, out: &mut Vec<u32>) -> u64 {
        let n = self.next.load(Ordering::Relaxed).min(self.slots.len());
        for slot in &self.slots[..n] {
            let value = slot.load(Ordering::Relaxed);
            if value != 0 {
                out.push(value);
            }
        }
        self.overflow.load(Ordering::Relaxed)
    }
}

#[derive(Default)]
struct Counters {
    received: AtomicU64,
    parse_failed: AtomicU64,
    latency_ts_missing: AtomicU64,
}

fn summarize_latency(samples: &[u32], overflow: u64) -> String {
    if samples.is_empty() {
        return format!("latency_samples=0 latency_overflow={overflow}");
    }
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let at = |p: f64| -> u32 {
        let i = ((sorted.len() - 1) as f64 * p).round() as usize;
        sorted[i.min(sorted.len() - 1)]
    };
    format!(
        "latency_us p50={} p99={} p999={} max={} samples={} overflow={overflow}",
        at(0.50),
        at(0.99),
        at(0.999),
        *sorted.last().unwrap_or(&0),
        sorted.len()
    )
}

struct RunResult {
    sent: u64,
    received: u64,
    parse_failed: u64,
    dropped_queue: u64,
    elapsed: Duration,
    send_elapsed: Duration,
    latency: Option<(Vec<u32>, u64)>,
}

fn print_result(label: &str, args: &Args, sent: u64, result: &RunResult) {
    let elapsed = result.elapsed.as_secs_f64().max(f64::MIN_POSITIVE);
    let msg_rate = result.received as f64 / elapsed;
    let send_rate = sent as f64 / result.send_elapsed.as_secs_f64().max(f64::MIN_POSITIVE);
    let bytes_rate = msg_rate * 3.0;
    let missing = sent.saturating_sub(result.received);
    println!(
        "{label} sent={} received={} missing={} parse_failed={} dropped_queue={} elapsed_ms={:.1} send_ms={:.1} msgs_per_sec={:.0} send_msgs_per_sec={:.0} bytes_per_sec={:.0}",
        sent,
        result.received,
        missing,
        result.parse_failed,
        result.dropped_queue,
        elapsed * 1000.0,
        result.send_elapsed.as_secs_f64() * 1000.0,
        msg_rate,
        send_rate,
        bytes_rate
    );
    if let Some((samples, overflow)) = &result.latency {
        println!("{label} {}", summarize_latency(samples, *overflow));
    }
    if args.mode == Mode::Paced && args.seconds > 0.0 {
        println!(
            "{label} target_rate={:.0} achieved_rate={:.0} (elapsed {:.3}s)",
            args.rate, msg_rate, elapsed
        );
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("__child-sender") {
        run_child_sender();
        return;
    }
    let args = match Args::parse() {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("{msg}");
            std::process::exit(2);
        }
    };
    let result = match args.path {
        Path::Inproc => run_inproc(&args),
        Path::Midir => run_midir(&args),
        Path::Raw => run_raw(&args),
        Path::XprocRaw => run_xproc(&args, false),
        Path::XprocMidir => run_xproc(&args, true),
    };
    print_result(
        &format!(
            "path={:?} mode={:?} batch={}",
            args.path, args.mode, args.batch
        ),
        &args,
        result.sent,
        &result,
    );
}

fn run_inproc(args: &Args) -> RunResult {
    let n = args.messages;
    let (mut producer, mut consumer) = rtrb::RingBuffer::<MidiEvent>::new(65_536);
    let start = Instant::now();
    let mut received = 0u64;
    for seq in 0..n {
        let msg = message_for(seq);
        if let Some(ev) = parse_event(&msg) {
            let mut pending = Some(ev);
            while let Some(ev) = pending.take() {
                match producer.push(ev) {
                    Ok(()) => break,
                    Err(rtrb::PushError::Full(ev)) => {
                        if consumer.pop().is_ok() {
                            received += 1;
                        }
                        pending = Some(ev);
                        std::hint::spin_loop();
                    }
                }
            }
        }
        if seq & 63 == 63 {
            while let Ok(ev) = consumer.pop() {
                let _ = std::hint::black_box(ev);
                received += 1;
            }
        }
    }
    while let Ok(ev) = consumer.pop() {
        let _ = std::hint::black_box(ev);
        received += 1;
    }
    let elapsed = start.elapsed();
    RunResult {
        sent: n,
        received,
        parse_failed: 0,
        dropped_queue: 0,
        elapsed,
        send_elapsed: elapsed,
        latency: None,
    }
}

fn run_midir(args: &Args) -> RunResult {
    let source_name = format!("yinhe-coremidi-bench-src-{}", std::process::id());
    let output = midir::MidiOutput::new("yinhe-coremidi-bench-tx").expect("创建 MIDI 输出");
    use midir::os::unix::VirtualOutput;
    let mut connection = output
        .create_virtual(&source_name)
        .expect("创建虚拟 MIDI 源");

    let mut input = None;
    for _ in 0..400 {
        if let Ok(stream) = MidiInputStream::open(&source_name) {
            input = Some(stream);
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let mut input = input.expect("MidiInputStream 未发现测试虚拟源");

    let counters = Arc::new(Counters::default());
    let latency = Arc::new(LatencySamples::new(MAX_LATENCY_SAMPLES));
    let (mut send_time_prod, send_time_cons) = rtrb::RingBuffer::<Instant>::new(SEND_TIME_RING);
    let stop = Arc::new(AtomicBool::new(false));
    let record_latency = args.latency;

    let consumer_counters = Arc::clone(&counters);
    let consumer_latency = Arc::clone(&latency);
    let consumer_stop = Arc::clone(&stop);
    let consumer = thread::spawn(move || {
        let mut send_time_cons = send_time_cons;
        let mut missing_ts = 0u64;
        let mut drain_once = |input: &mut MidiInputStream| -> usize {
            let events = input.drain();
            let n = events.len();
            consumer_counters
                .received
                .fetch_add(n as u64, Ordering::Relaxed);
            if record_latency {
                let now = Instant::now();
                for _ in &events {
                    match send_time_cons.pop() {
                        Ok(sent_at) => {
                            let us = now.saturating_duration_since(sent_at).as_micros();
                            consumer_latency.record(us.min(u32::MAX as u128) as u32);
                        }
                        Err(_) => missing_ts += 1,
                    }
                }
            }
            n
        };
        while !consumer_stop.load(Ordering::Relaxed) {
            if drain_once(&mut input) == 0 {
                std::hint::spin_loop();
            }
        }
        while drain_once(&mut input) > 0 {}
        (missing_ts, input.dropped())
    });

    let total = if args.mode == Mode::Max {
        args.messages
    } else {
        (args.rate * args.seconds).round().max(1.0) as u64
    };
    let start = Instant::now();
    let mut sent = 0u64;
    let mut ts_overflow = 0u64;
    let send_start = Instant::now();
    while sent < total {
        if args.mode == Mode::Paced {
            let due = start + Duration::from_secs_f64(sent as f64 / args.rate);
            wait_until(due);
        }
        let msg = message_for(sent);
        if args.latency && send_time_prod.push(Instant::now()).is_err() {
            ts_overflow += 1;
        }
        if connection.send(&msg).is_err() {
            sent += 1;
            continue;
        }
        sent += 1;
    }
    let send_elapsed = send_start.elapsed();
    if args.mode == Mode::Paced {
        let end_due = start + Duration::from_secs_f64(total as f64 / args.rate);
        wait_until(end_due);
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    while counters.received.load(Ordering::Relaxed) < sent && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
    }
    stop.store(true, Ordering::Relaxed);
    let (missing_ts, dropped_queue) = consumer.join().expect("消费者线程");
    let elapsed = start.elapsed();
    let received = counters.received.load(Ordering::Relaxed);
    let mut samples = Vec::new();
    let latency_overflow = latency.merge(&mut samples);
    RunResult {
        sent,
        received,
        parse_failed: counters.parse_failed.load(Ordering::Relaxed),
        dropped_queue,
        elapsed,
        send_elapsed,
        latency: args
            .latency
            .then_some((samples, latency_overflow + ts_overflow + missing_ts)),
    }
}

fn run_raw(args: &Args) -> RunResult {
    let dest_name = format!("yinhe-coremidi-bench-dst-{}", std::process::id());
    let rx_client =
        coremidi::Client::new("yinhe-coremidi-bench-rx").expect("创建 CoreMIDI 接收 client");
    let counters = Arc::new(Counters::default());
    let latency = Arc::new(LatencySamples::new(MAX_LATENCY_SAMPLES));
    let (mut send_time_prod, send_time_cons) = rtrb::RingBuffer::<Instant>::new(SEND_TIME_RING);
    let callback_counters = Arc::clone(&counters);
    let callback_latency = Arc::clone(&latency);
    let record_latency = args.latency;
    let mut send_time_cons = Some(send_time_cons);
    let _destination = rx_client
        .virtual_destination(&dest_name, move |packets: &coremidi::PacketList| {
            let now = Instant::now();
            let mut count = 0u64;
            for packet in packets.iter() {
                let data = packet.data();
                let mut i = 0usize;
                while i < data.len() {
                    let status = data[i];
                    if status & 0x80 == 0 {
                        i += 1;
                        continue;
                    }
                    let len = match status & 0xF0 {
                        0x80 | 0x90 | 0xA0 | 0xB0 | 0xE0 => 3usize,
                        0xC0 | 0xD0 => 2,
                        _ => break,
                    };
                    if i + len > data.len() {
                        break;
                    }
                    if parse_event(&data[i..i + len]).is_none() {
                        callback_counters
                            .parse_failed
                            .fetch_add(1, Ordering::Relaxed);
                    }
                    count += 1;
                    if record_latency {
                        match send_time_cons.as_mut().and_then(|c| c.pop().ok()) {
                            Some(sent_at) => {
                                let us = now.saturating_duration_since(sent_at).as_micros();
                                callback_latency.record(us.min(u32::MAX as u128) as u32);
                            }
                            None => {
                                callback_counters
                                    .latency_ts_missing
                                    .fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                    i += len;
                }
            }
            callback_counters
                .received
                .fetch_add(count, Ordering::Relaxed);
        })
        .expect("创建虚拟 MIDI 目标");

    let tx_client =
        coremidi::Client::new("yinhe-coremidi-bench-tx").expect("创建 CoreMIDI 发送 client");
    let output_port = tx_client.output_port("bench-out").expect("创建输出端口");
    let mut destination = None;
    for _ in 0..400 {
        for dest in coremidi::Destinations {
            if dest.display_name().as_deref() == Some(dest_name.as_str()) {
                destination = Some(dest);
                break;
            }
        }
        if destination.is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let destination = destination.expect("发送端未发现测试虚拟目标");

    let batch = args.batch.max(1);
    let total = if args.mode == Mode::Max {
        args.messages
    } else {
        let raw = (args.rate * args.seconds).round().max(batch as f64) as u64;
        raw.div_ceil(batch as u64) * batch as u64
    };
    let mut packet_buffer = coremidi::PacketBuffer::with_capacity(batch * 16 + 256);
    let start = Instant::now();
    let send_start = Instant::now();
    let mut sent = 0u64;
    let mut ts_overflow = 0u64;
    while sent < total {
        if args.mode == Mode::Paced {
            let due = start + Duration::from_secs_f64(sent as f64 / args.rate);
            wait_until(due);
        }
        packet_buffer.clear();
        let count = (total - sent).min(batch as u64) as usize;
        let batch_now = Instant::now();
        for j in 0..count {
            let msg = message_for(sent + j as u64);
            if args.latency && send_time_prod.push(batch_now).is_err() {
                ts_overflow += 1;
            }
            packet_buffer.push_data(0, &msg);
        }
        let _ = output_port.send(&destination, &packet_buffer);
        sent += count as u64;
    }
    let send_elapsed = send_start.elapsed();
    if args.mode == Mode::Paced {
        let end_due = start + Duration::from_secs_f64(total as f64 / args.rate);
        wait_until(end_due);
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    while counters.received.load(Ordering::Relaxed) < sent && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
    }
    let elapsed = start.elapsed();
    let received = counters.received.load(Ordering::Relaxed);
    let mut samples = Vec::new();
    let latency_overflow = latency.merge(&mut samples);
    RunResult {
        sent,
        received,
        parse_failed: counters.parse_failed.load(Ordering::Relaxed),
        dropped_queue: 0,
        elapsed,
        send_elapsed,
        latency: args.latency.then_some((
            samples,
            latency_overflow + ts_overflow + counters.latency_ts_missing.load(Ordering::Relaxed),
        )),
    }
}

/// 跨进程基准：父进程建虚拟 CoreMIDI 目标，子进程负责发送。
fn run_xproc(args: &Args, use_midir_sender: bool) -> RunResult {
    let dest_name = format!("yinhe-coremidi-bench-xproc-{}", std::process::id());
    let rx_client =
        coremidi::Client::new("yinhe-coremidi-bench-xproc-rx").expect("创建 CoreMIDI 接收 client");
    let counters = Arc::new(Counters::default());
    let callback_counters = Arc::clone(&counters);
    let _destination = rx_client
        .virtual_destination(&dest_name, move |packets: &coremidi::PacketList| {
            let (count, failed) = parse_packet_list(packets);
            if failed > 0 {
                callback_counters
                    .parse_failed
                    .fetch_add(failed, Ordering::Relaxed);
            }
            callback_counters
                .received
                .fetch_add(count, Ordering::Relaxed);
        })
        .expect("创建虚拟 MIDI 目标");

    let exe = std::env::current_exe().expect("获取当前可执行文件");
    let batch = if use_midir_sender {
        1
    } else {
        args.batch.max(1)
    };
    let mut child = Command::new(exe)
        .arg("__child-sender")
        .arg(&dest_name)
        .arg(if use_midir_sender { "midir" } else { "raw" })
        .arg(args.messages.to_string())
        .arg(batch.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("启动发送子进程");
    let mut child_in = child.stdin.take().expect("子进程 stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("子进程 stdout"));
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).expect("读取子进程输出");
        if n == 0 {
            panic!("发送子进程在 ready 前退出");
        }
        if line.starts_with("ready") {
            break;
        }
    }
    let start = Instant::now();
    child_in.write_all(b"g").expect("通知子进程开始");
    child_in.flush().ok();
    let mut sent = args.messages;
    let mut child_send_ms = 0.0f64;
    loop {
        line.clear();
        let n = reader.read_line(&mut line).expect("读取子进程输出");
        if n == 0 {
            break;
        }
        if let Some(rest) = line.strip_prefix("done ") {
            let mut parts = rest.split_whitespace();
            sent = parts
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(args.messages);
            child_send_ms = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0.0);
            break;
        }
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while counters.received.load(Ordering::Relaxed) < sent && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
    }
    // 允许子进程退出（其间 CoreMIDI 出站队列已投递或被真实丢弃）。
    child_in.write_all(b"a").ok();
    child_in.flush().ok();
    let _ = child.wait();
    let elapsed = start.elapsed();
    let received = counters.received.load(Ordering::Relaxed);
    RunResult {
        sent,
        received,
        parse_failed: counters.parse_failed.load(Ordering::Relaxed),
        dropped_queue: 0,
        elapsed,
        send_elapsed: Duration::from_secs_f64(child_send_ms / 1000.0),
        latency: None,
    }
}

fn write_stdout_line(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn wait_child_go() {
    let mut buf = [0u8; 1];
    let _ = std::io::stdin().lock().read_exact(&mut buf);
}

fn find_destination(dest_name: &str) -> coremidi::Destination {
    for _ in 0..400 {
        for dest in coremidi::Destinations {
            if dest.display_name().as_deref() == Some(dest_name) {
                return dest;
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("子进程未发现目标 {dest_name}");
}

fn find_midir_destination(dest_name: &str) -> (midir::MidiOutput, midir::MidiOutputPort) {
    for _ in 0..400 {
        let output =
            midir::MidiOutput::new("yinhe-coremidi-bench-child-midir").expect("创建 midir 输出");
        for port in output.ports() {
            if output.port_name(&port).ok().as_deref() == Some(dest_name) {
                return (output, port);
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("midir 子进程未发现目标 {dest_name}");
}

fn run_child_sender() {
    let argv: Vec<String> = std::env::args().collect();
    if argv.len() < 6 {
        eprintln!("__child-sender 参数不完整");
        std::process::exit(2);
    }
    let dest_name = &argv[2];
    let sender = &argv[3];
    let total: u64 = argv[4].parse().expect("total");
    let batch: usize = argv[5].parse().expect("batch");
    match sender.as_str() {
        "raw" => {
            let client = coremidi::Client::new("yinhe-coremidi-bench-child-tx")
                .expect("创建子进程 CoreMIDI client");
            let output_port = client.output_port("child-out").expect("创建子进程输出端口");
            let destination = find_destination(dest_name);
            write_stdout_line("ready");
            wait_child_go();
            let start = Instant::now();
            let mut packet_buffer = coremidi::PacketBuffer::with_capacity(batch * 16 + 256);
            let mut sent = 0u64;
            while sent < total {
                packet_buffer.clear();
                let count = (total - sent).min(batch as u64) as usize;
                for j in 0..count {
                    let msg = message_for(sent + j as u64);
                    packet_buffer.push_data(0, &msg);
                }
                let _ = output_port.send(&destination, &packet_buffer);
                sent += count as u64;
            }
            let send_ms = start.elapsed().as_secs_f64() * 1000.0;
            write_stdout_line(&format!("done {sent} {send_ms}"));
            // 等父进程确认收齐/超时后再退出，避免进程退出时清掉尚未投递的 CoreMIDI 出站队列。
            let mut ack = [0u8; 1];
            let _ = std::io::stdin().lock().read_exact(&mut ack);
        }
        "midir" => {
            let (output, port) = find_midir_destination(dest_name);
            let mut conn = output
                .connect(&port, "yinhe-bench-child")
                .expect("连接目标端口");
            write_stdout_line("ready");
            wait_child_go();
            let start = Instant::now();
            for seq in 0..total {
                let msg = message_for(seq);
                let _ = conn.send(&msg);
            }
            let send_ms = start.elapsed().as_secs_f64() * 1000.0;
            write_stdout_line(&format!("done {total} {send_ms}"));
            let mut ack = [0u8; 1];
            let _ = std::io::stdin().lock().read_exact(&mut ack);
        }
        other => panic!("未知子进程发送方式 {other}"),
    }
}

fn wait_until(deadline: Instant) {
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let remain = deadline - now;
        if remain > Duration::from_micros(500) {
            thread::sleep(remain - Duration::from_micros(500));
        } else {
            std::hint::spin_loop();
        }
    }
}
