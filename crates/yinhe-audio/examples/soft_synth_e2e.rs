//! Yinhe Synth 生产服务端到端受控验证（独立发送进程 → CoreMIDI 虚拟目的端 → 生产 SoftSynthService）。
//!
//! 用法：
//!   cargo run --release -p yinhe-audio --example soft_synth_e2e -- \
//!       --sf <sf2|sfz> --output null|device [--port "Yinhe Synth E2E"] [--duration 0.8] [--volume 0.2]
//!
//! 先 `--output null` 做离线验证，确认 PCM/安全计数与丢包正常后再用 `--output device` 做受控真实设备验证。
//! 发送端是本程序派生的独立子进程（raw CoreMIDI），验证跨进程虚拟目的端而非进程内注入。

#[cfg(target_os = "macos")]
mod imp {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use yinhe_audio::{SoftSynthConfig, SoftSynthOutputMode, SoftSynthService, SoftSynthState};
    use yinhe_types::Interpolation;

    struct Args {
        sender_port: Option<String>,
        sender_duration: f64,
        output: String,
        sf: String,
        port: String,
        duration: f64,
        volume: f32,
    }

    impl Default for Args {
        fn default() -> Self {
            Self {
                sender_port: None,
                sender_duration: 0.8,
                output: "null".into(),
                sf: String::new(),
                port: String::new(),
                duration: 0.8,
                volume: 0.2,
            }
        }
    }

    fn parse_args() -> Result<Args, String> {
        let mut a = Args::default();
        let raw: Vec<String> = std::env::args().skip(1).collect();
        let mut it = raw.into_iter();
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--sender" => {
                    a.sender_port = Some(String::new());
                    // 兼容 --sender --port name 或 --sender --port=name
                    let next = it.next().ok_or("--sender 需要端口名")?;
                    if let Some(v) = next.strip_prefix("--port=") {
                        a.sender_port = Some(v.to_string());
                    } else if next == "--port" {
                        a.sender_port = Some(it.next().ok_or("--port 缺少值")?);
                    } else {
                        a.sender_port = Some(next);
                    }
                }
                "--output" => a.output = it.next().ok_or("--output 缺少值")?,
                "--sf" => a.sf = it.next().ok_or("--sf 缺少值")?,
                "--port" => a.port = it.next().ok_or("--port 缺少值")?,
                "--duration" => {
                    let v = it.next().ok_or("--duration 缺少值")?;
                    a.duration = v.parse().map_err(|_| format!("非法 duration: {v}"))?;
                }
                "--sender-duration" => {
                    let v = it.next().ok_or("--sender-duration 缺少值")?;
                    a.sender_duration = v
                        .parse()
                        .map_err(|_| format!("非法 sender-duration: {v}"))?;
                }
                "--volume" => {
                    let v = it.next().ok_or("--volume 缺少值")?;
                    a.volume = v.parse().map_err(|_| format!("非法 volume: {v}"))?;
                }
                other => return Err(format!("未知参数: {other}")),
            }
        }
        if a.sender_port.is_none() {
            if a.sf.is_empty() {
                return Err("缺少 --sf <sf2|sfz>".into());
            }
            if a.port.is_empty() {
                a.port = format!("Yinhe Synth E2E {}", std::process::id());
            }
        }
        Ok(a)
    }

    fn getrusage_stats() -> (f64, f64, f64) {
        unsafe {
            let mut ru: libc::rusage = std::mem::zeroed();
            if libc::getrusage(libc::RUSAGE_SELF, &mut ru) != 0 {
                return (0.0, 0.0, 0.0);
            }
            let user = ru.ru_utime.tv_sec as f64 + ru.ru_utime.tv_usec as f64 / 1e6;
            let sys = ru.ru_stime.tv_sec as f64 + ru.ru_stime.tv_usec as f64 / 1e6;
            let maxrss = ru.ru_maxrss as f64 / (1024.0 * 1024.0);
            (user, sys, maxrss)
        }
    }

    fn run_sender(port: &str, duration: f64) -> Result<(), String> {
        let client =
            coremidi::Client::new("yinhe-soft-synth-e2e-sender").map_err(|e| e.to_string())?;
        let output_port = client
            .output_port("yinhe-soft-synth-e2e-out")
            .map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let destination = loop {
            if let Some(dest) = coremidi::Destinations
                .into_iter()
                .find(|d| d.display_name().as_deref() == Some(port))
            {
                break dest;
            }
            if Instant::now() > deadline {
                return Err(format!("发送进程未发现 CoreMIDI 目的端 {port}"));
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let mut buffer = coremidi::PacketBuffer::with_capacity(256);
        let mut send = |bytes: &[u8]| {
            buffer.clear();
            buffer.push_data(0, bytes);
            let _ = output_port.send(&destination, &buffer);
        };
        send(&[0x90, 60, 96]);
        send(&[0xB0, 7, 100]);
        send(&[0xB0, 10, 64]);
        send(&[0xE0, 0x00, 0x60]);
        println!("ready");
        let _ = std::io::stdout().flush();
        let mut go = [0u8; 1];
        let _ = std::io::stdin().read_exact(&mut go);
        send(&[0x91, 64, 88]);
        std::thread::sleep(Duration::from_secs_f64(duration));
        send(&[0x80, 60, 0]);
        send(&[0x81, 64, 0]);
        println!("done");
        let _ = std::io::stdout().flush();
        Ok(())
    }

    pub fn main() {
        let args = match parse_args() {
            Ok(a) => a,
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(2);
            }
        };
        if let Some(port) = args.sender_port.as_deref() {
            if let Err(e) = run_sender(port, args.sender_duration) {
                eprintln!("发送失败: {e}");
                std::process::exit(2);
            }
            return;
        }
        let mode = match args.output.as_str() {
            "null" => SoftSynthOutputMode::Null,
            "device" => SoftSynthOutputMode::SystemDefault,
            other => {
                eprintln!("未知 --output {other}（仅 null|device）");
                std::process::exit(2);
            }
        };
        let config = SoftSynthConfig {
            port_name: args.port.clone(),
            soundfont_paths: vec![std::path::PathBuf::from(&args.sf)],
            master_volume: args.volume.clamp(0.0, 1.0),
            max_voices: 2048,
            key_voice_limit: Some(4),
            adaptive_budget: true,
            interpolation: Interpolation::Linear.code(),
        };
        let (_, _, rss_before) = getrusage_stats();
        let started = Instant::now();
        let mut service = match SoftSynthService::start_with_output(config, mode) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("启动失败: {e}");
                std::process::exit(2);
            }
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let st = service.status();
            if st.state == SoftSynthState::Running {
                break;
            }
            if st.state == SoftSynthState::Error {
                eprintln!("软音源错误: {:?}", st.error);
                std::process::exit(2);
            }
            if Instant::now() > deadline {
                eprintln!("等待软音源启动超时: {st:?}");
                std::process::exit(2);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let load_ms = started.elapsed().as_secs_f64() * 1000.0;
        let (_, _, rss_after_load) = getrusage_stats();
        let exe = std::env::current_exe()
            .map_err(|e| e.to_string())
            .unwrap_or_default();
        let mut child = Command::new(&exe)
            .arg("--sender")
            .arg("--port")
            .arg(&args.port)
            .arg("--sender-duration")
            .arg(args.duration.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn sender");
        let mut child_stdout = BufReader::new(child.stdout.take().expect("stdout"));
        let mut ready = String::new();
        if child_stdout.read_line(&mut ready).unwrap_or(0) == 0 {
            eprintln!("发送子进程未就绪");
            let _ = child.kill();
            std::process::exit(2);
        }
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(b"g");
            let _ = stdin.flush();
        }
        let start = Instant::now();
        std::thread::sleep(Duration::from_secs_f64(args.duration + 0.25));
        let mut done = String::new();
        let _ = child_stdout.read_line(&mut done);
        let _ = child.wait();
        let mid = service.status();
        let (cpu1, cpu2, maxrss) = getrusage_stats();
        let (_, _, rss_end) = getrusage_stats();
        std::thread::sleep(Duration::from_millis(50));
        let status = service.status();
        service.stop();
        println!(
            concat!(
                "{{\"output\":\"{}\",\"port\":\"{}\",\"load_ms\":{:.1},",
                "\"wall_ms\":{:.1},\"received\":{},\"scheduled\":{},\"late\":{},\"late_max_frames\":{},",
                "\"queue_peak\":{},\"queue_capacity\":{},\"dropped\":{},\"overflow\":{},\"panic\":{},",
                "\"active_voices\":{},\"budget\":{},\"peak\":{:.6},\"peak_max\":{:.6},",
                "\"underrun_frames\":{},\"underrun_callbacks\":{},\"muted_blocks\":{},",
                "\"non_finite\":{},\"abnormal\":{},\"clean\":{},",
                "\"cpu_ms\":{:.1},\"rss_before_mb\":{:.1},\"rss_after_load_mb\":{:.1},",
                "\"rss_end_mb\":{:.1},\"rss_peak_mb\":{:.1}}}"
            ),
            args.output,
            args.port,
            load_ms,
            start.elapsed().as_secs_f64() * 1000.0,
            status.received_events,
            status.scheduled_events,
            status.late_events,
            status.late_max_frames,
            status.queue_peak,
            status.queue_capacity,
            status.dropped_total,
            status.overflow_count,
            status.panic_count,
            mid.active_voices.max(status.active_voices),
            mid.effective_voice_budget
                .max(status.effective_voice_budget),
            status.output_peak,
            status.output_peak_max,
            status.underrun_frames,
            status.underrun_callbacks,
            status.output_safety.muted_blocks,
            status.output_safety.non_finite_samples,
            status.output_safety.abnormal_samples,
            status.is_clean(),
            (cpu1 + cpu2) * 1000.0,
            rss_before,
            rss_after_load,
            rss_end,
            maxrss,
        );
    }
}

#[cfg(target_os = "macos")]
fn main() {
    imp::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("soft_synth_e2e 第一版仅支持 macOS CoreMIDI/CoreAudio");
    std::process::exit(2);
}
