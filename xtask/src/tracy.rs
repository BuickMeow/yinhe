//! 一条命令的前台 Tracy 采集：构建 Tracy 版应用、等待 8086 监听、启动
//! tracy-capture、结束后自动导出 CSV，并按时间戳创建不覆盖旧资料的输出目录。
//!
//! 采集由用户操作 MIDI 后回终端按 Ctrl-C（或 `--seconds` 自动结束）完成；
//! 父进程吞掉 SIGINT 以继续导出 CSV，capture 子进程保持默认信号处理。

use std::fs::{self, File};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::cmd::{cargo, cmd, status, workspace_root};

struct Options {
    seconds: Option<u64>,
    out: Option<PathBuf>,
    no_build: bool,
    keep_app: bool,
}

fn parse_args(args: &[String]) -> Result<Option<Options>, ExitCode> {
    let mut opts = Options {
        seconds: None,
        out: None,
        no_build: false,
        keep_app: false,
    };
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => {
                println!(
                    "用法: cargo xtask tracy [选项]\n\n\
                     一条命令完成：构建 Tracy 版应用 -> 启动应用 -> 等待 127.0.0.1:8086 ->\n\
                     启动 tracy-capture -> 用户操作 MIDI -> Enter（或定时）结束 -> 导出 CSV。\n\n\
                     选项:\n  \
                     --seconds <N>   采集 N 秒后自动结束（默认由用户 Enter 结束）\n  \
                     --out <DIR>     指定输出目录（已存在时自动追加 -1/-2，不覆盖旧资料）\n  \
                     --keep-app      采集结束后不关闭应用（默认关闭本次启动的应用）\n  \
                     --no-build      跳过构建与 Tracy 应用准备（复用 target/tracy/Yinhe-tracy.app）"
                );
                return Ok(None);
            }
            "--seconds" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("--seconds 需要秒数");
                    return Err(ExitCode::FAILURE);
                };
                match v.parse::<u64>() {
                    Ok(n) if n > 0 => opts.seconds = Some(n),
                    _ => {
                        eprintln!("--seconds 需要正整数");
                        return Err(ExitCode::FAILURE);
                    }
                }
            }
            "--out" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("--out 需要目录");
                    return Err(ExitCode::FAILURE);
                };
                opts.out = Some(PathBuf::from(v));
            }
            "--keep-app" => opts.keep_app = true,
            "--no-build" => opts.no_build = true,
            other => {
                eprintln!(
                    "未知参数: {other}\n用法: cargo xtask tracy [--seconds N] [--out DIR] [--keep-app] [--no-build]"
                );
                return Err(ExitCode::FAILURE);
            }
        }
        i += 1;
    }
    Ok(Some(opts))
}

pub fn run(args: &[String]) -> ExitCode {
    let opts = match parse_args(args) {
        Ok(Some(o)) => o,
        Ok(None) => return ExitCode::SUCCESS,
        Err(code) => return code,
    };
    match run_inner(&opts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => code,
    }
}

fn run_inner(opts: &Options) -> Result<(), ExitCode> {
    let root = workspace_root();
    let app = prepare_tracy_app(&root, opts.no_build)?;
    let exe = app.join("Contents/MacOS/yinhe-egui");
    if !exe.exists() {
        eprintln!("未找到 Tracy 应用可执行文件: {}", exe.display());
        return Err(ExitCode::FAILURE);
    }

    let out = unique_dir(match &opts.out {
        Some(dir) => resolve_out_dir(&root, dir),
        None => default_out_dir(&root),
    })?;
    let app_out = out.join("app.out");
    let perf_log = out.join("perf.log");
    let trace = out.join("capture.tracy");
    println!("采集目录: {}", out.display());

    let stdout = File::create(&app_out).map_err(|e| io_err(&app_out, &e))?;
    let stderr = File::create(&perf_log).map_err(|e| io_err(&perf_log, &e))?;
    let mut app_cmd = Command::new(&exe);
    app_cmd
        .env("YIN_PERF", "1")
        .env("YIN_PERF_LATENCY", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    // 应用独立进程组：终端的 Ctrl-C 只结束 capture（以及被父进程捕获），
    // 不会在导出前打断应用或提前关闭日志。
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        app_cmd.process_group(0);
    }
    let mut app_child = app_cmd.spawn().map_err(|e| spawn_err(&exe, &e))?;
    println!(
        "已启动 Tracy 应用（PID {}），等待 127.0.0.1:8086 监听...",
        app_child.id()
    );
    if let Err(code) = wait_for_port(&mut app_child, Duration::from_secs(20)) {
        let _ = app_child.kill();
        let _ = app_child.wait();
        eprintln!(
            "等待 Tracy 端口失败；查看应用日志: {} 与 {}",
            app_out.display(),
            perf_log.display()
        );
        return Err(code);
    }
    println!("Tracy 客户端已监听 127.0.0.1:8086。");
    println!("请打开 MIDI 并执行要采集的操作。");
    if let Some(secs) = opts.seconds {
        println!("采集将在 {secs} 秒后自动结束并导出 CSV。");
    } else {
        println!("操作完成后回到本终端按 Enter 结束采集并导出 CSV（Ctrl-C 也可）。");
    }

    #[cfg(unix)]
    catch_sigint();
    let status = run_capture(&trace, opts.seconds);
    let capture_ok = trace.metadata().map(|m| m.len() > 0).unwrap_or(false);
    if !capture_ok {
        eprintln!(
            "未生成有效 trace（capture 退出: {:?}）。确认 tracy-capture 已安装且 Tracy 应用未被提前关闭。",
            status
        );
        if !opts.keep_app {
            let _ = app_child.kill();
            let _ = app_child.wait();
        }
        return Err(ExitCode::FAILURE);
    }

    println!("采集结束，正在导出 CSV...");
    let summary = out.join("capture.csv");
    let events = out.join("capture.events.csv");
    let frames = out.join("capture.frames.csv");
    export_csv("tracy-csvexport", &[], &trace, &summary)?;
    export_csv("tracy-csvexport", &["-u", "-p"], &trace, &events)?;
    if let Err(code) = export_csv("tracy-csvexport", &["-F", "-S"], &trace, &frames) {
        eprintln!("警告: 帧统计 CSV 导出失败（trace 与其它 CSV 已保留）");
        let _ = code;
    }

    if !opts.keep_app {
        let _ = app_child.kill();
        let _ = app_child.wait();
    }
    println!("采集完成。");
    println!("  trace:    {}", trace.display());
    println!("  summary:  {}", summary.display());
    println!("  events:   {}", events.display());
    if frames.exists() {
        println!("  frames:   {}", frames.display());
    }
    println!("  perf:     {}", perf_log.display());
    if opts.keep_app {
        println!(
            "应用仍在运行（PID {}），可继续查看或手动关闭。",
            app_child.id()
        );
    }
    Ok(())
}

fn prepare_tracy_app(root: &Path, no_build: bool) -> Result<PathBuf, ExitCode> {
    let tracy_app = root.join("target/tracy/Yinhe-tracy.app");
    if no_build {
        if tracy_app.join("Contents/MacOS/yinhe-egui").exists() {
            return Ok(tracy_app);
        }
        eprintln!(
            "--no-build 需要已存在的 {}，请先不带 --no-build 运行一次",
            tracy_app.display()
        );
        return Err(ExitCode::FAILURE);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (root, tracy_app);
        eprintln!("cargo xtask tracy 目前仅支持 macOS 本地 .app 采集");
        return Err(ExitCode::FAILURE);
    }
    #[cfg(target_os = "macos")]
    {
        let normal_app = root.join("target/release/bundle/osx/Yinhe.app");
        let normal_plist = normal_app.join("Contents/Info.plist");
        crate::bundle_macos::build_and_bundle(false)?;
        crate::bundle_macos::patch_info_plist(
            &normal_app.to_string_lossy(),
            &normal_plist.to_string_lossy(),
        )?;
        status(cargo().args([
            "build",
            "--release",
            "-p",
            "yinhe-egui",
            "--features",
            "tracy",
        ]))?;
        let tracy_app_s = tracy_app.to_string_lossy().into_owned();
        if tracy_app.exists() {
            fs::remove_dir_all(&tracy_app).map_err(|e| io_err(&tracy_app, &e))?;
        }
        if let Some(parent) = tracy_app.parent() {
            fs::create_dir_all(parent).map_err(|e| io_err(parent, &e))?;
        }
        status(cmd("cp").args(["-R"]).arg(&normal_app).arg(&tracy_app))?;
        let src = root.join("target/release/yinhe-egui");
        let dst = tracy_app.join("Contents/MacOS/yinhe-egui");
        fs::copy(&src, &dst).map_err(|e| io_err(&dst, &e))?;
        println!("Tracy 应用已准备: {tracy_app_s}");
        Ok(tracy_app)
    }
}

fn default_out_dir(root: &Path) -> PathBuf {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    root.join("target/tracy").join(format!("session-{secs}"))
}

fn resolve_out_dir(root: &Path, dir: &Path) -> PathBuf {
    if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        root.join(dir)
    }
}

/// 返回一个尚未存在的目录名；已存在时追加 -1/-2…，绝不覆盖历史资料。
fn unique_dir(base: PathBuf) -> Result<PathBuf, ExitCode> {
    let mut candidate = base.clone();
    let mut n = 1u32;
    while candidate.exists() {
        let mut name = base
            .file_name()
            .map(|s| s.to_os_string())
            .unwrap_or_default();
        name.push(format!("-{n}"));
        candidate = base.with_file_name(name);
        n = n.saturating_add(1);
        if n > 10_000 {
            eprintln!("无法找到可用的输出目录: {}", base.display());
            return Err(ExitCode::FAILURE);
        }
    }
    fs::create_dir_all(&candidate).map_err(|e| io_err(&candidate, &e))?;
    Ok(candidate)
}

fn wait_for_port(app: &mut Child, timeout: Duration) -> Result<(), ExitCode> {
    let addr: SocketAddr = ([127, 0, 0, 1], 8086).into();
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(Some(status)) = app.try_wait() {
            eprintln!("Tracy 应用提前退出: {status:?}");
            return Err(ExitCode::FAILURE);
        }
        if TcpStream::connect_timeout(&addr, Duration::from_millis(80)).is_ok() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            eprintln!("等待 127.0.0.1:8086 超时（应用可能不是 Tracy 构建或启动失败）");
            return Err(ExitCode::FAILURE);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// 运行 tracy-capture：手动模式读终端 Enter（或捕获到 Ctrl-C 使 capture 自行结束），
/// `--seconds` 模式由 capture 自己定时退出。返回退出状态文本用于错误提示。
fn run_capture(trace: &Path, seconds: Option<u64>) -> Option<String> {
    let mut cmd = Command::new("tracy-capture");
    cmd.args(["-o"]).arg(trace).stdin(Stdio::null());
    if let Some(secs) = seconds {
        cmd.args(["-s", &secs.to_string()]);
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                eprintln!("未找到 tracy-capture；请先安装 Tracy 采集工具并确保在 PATH 中");
            } else {
                eprintln!("无法启动 tracy-capture: {e}");
            }
            return None;
        }
    };
    let enter_rx = if seconds.is_none() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            let _ = tx.send(());
        });
        Some(rx)
    } else {
        None
    };
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(format!("{status:?}")),
            Ok(None) => {}
            Err(e) => {
                eprintln!("等待 tracy-capture 失败: {e}");
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
        if let Some(rx) = &enter_rx
            && rx.try_recv().is_ok()
        {
            stop_capture(&mut child);
            return child.wait().ok().map(|s| format!("{s:?}"));
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn stop_capture(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id().to_string();
        let _ = Command::new("kill").args(["-INT", &pid]).status();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }
    let _ = child.kill();
}

fn export_csv(bin: &str, extra: &[&str], trace: &Path, out: &Path) -> Result<(), ExitCode> {
    let file = File::create(out).map_err(|e| io_err(out, &e))?;
    let mut cmd = Command::new(bin);
    cmd.args(extra).arg(trace).stdout(Stdio::from(file));
    match cmd.status() {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => {
            eprintln!("{bin} 导出失败（退出码 {:?}）: {}", s.code(), out.display());
            Err(ExitCode::FAILURE)
        }
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                eprintln!("未找到 {bin}；请先安装 Tracy 工具并确保在 PATH 中");
            } else {
                eprintln!("无法执行 {bin}: {e}");
            }
            Err(ExitCode::FAILURE)
        }
    }
}

fn io_err(path: &Path, e: &std::io::Error) -> ExitCode {
    eprintln!("文件操作失败 {}: {e}", path.display());
    ExitCode::FAILURE
}

fn spawn_err(program: &Path, e: &std::io::Error) -> ExitCode {
    eprintln!("无法启动 {}: {e}", program.display());
    ExitCode::FAILURE
}

#[cfg(unix)]
mod sigint {
    unsafe extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
    }
    extern "C" fn on_sigint(_: i32) {}
    /// 父进程捕获 SIGINT 以继续导出 CSV；exec 后子进程信号恢复默认，Ctrl-C 结束 capture。
    pub fn catch() {
        unsafe {
            signal(2, on_sigint as *const () as usize);
        }
    }
}

#[cfg(unix)]
fn catch_sigint() {
    sigint::catch();
}

#[cfg(not(unix))]
fn catch_sigint() {}
