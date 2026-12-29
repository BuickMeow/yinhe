//! guard 执行器：统一构建/测试/基准计时、超时、用例计数、跳过证据与状态汇总。
//!
//! 报告放在仓库 target/guard/run-<时间>-<pid>/ 下，日志与 report.md/json 同目录。

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::checks::{CheckKind, Plan, PlanItem, Requirement, TestSpec};
use super::docs;
use super::json::{self, Json};
use super::scope::Scope;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Passed,
    Failed,
    Blocked,
    Untested,
    NotApplicable,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Passed => "通过",
            Self::Failed => "失败",
            Self::Blocked => "受阻",
            Self::Untested => "未测",
            Self::NotApplicable => "不适用",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    Full,
    Fast,
    Editor,
    Perf,
    Flutter,
}

fn profile_runs(profile: Profile, kind: &CheckKind) -> bool {
    match profile {
        Profile::Full => true,
        Profile::Fast => matches!(
            kind,
            CheckKind::DocsDiff
                | CheckKind::DocsLinks
                | CheckKind::Fmt { .. }
                | CheckKind::Layers
                | CheckKind::FlutterAnalyze
        ),
        Profile::Editor => !matches!(
            kind,
            CheckKind::BenchQuick
                | CheckKind::BenchEdit
                | CheckKind::FlutterAnalyze
                | CheckKind::FlutterTest
        ),
        Profile::Perf => matches!(kind, CheckKind::BenchQuick | CheckKind::BenchEdit),
        Profile::Flutter => matches!(kind, CheckKind::FlutterAnalyze | CheckKind::FlutterTest),
    }
}

fn profile_deferred_reason(profile: Profile) -> &'static str {
    match profile {
        Profile::Full => "",
        Profile::Fast => "pre-commit 快检只执行文档/格式/分层检查；完整项由 pre-push/CI 执行",
        Profile::Editor => "CI editor 工作流只执行测试/静态检查；性能基准由 perf-check 工作流执行",
        Profile::Perf => "CI perf 工作流只执行性能基准；编辑/静态检查由 editor-check 工作流执行",
        Profile::Flutter => {
            "CI 移动端工作流只执行 Flutter 检查；Rust 测试由 editor-check 工作流执行"
        }
    }
}

#[derive(Debug, Clone)]
pub struct CommandRecord {
    pub phase: &'static str,
    pub name: String,
    pub command: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub duration_ms: u64,
    pub log_path: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct TestCounts {
    pub suites: u32,
    pub passed: u64,
    pub failed: u64,
    pub ignored: u64,
    pub filtered_out: u64,
    pub skip_markers: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct BenchCase {
    pub name: String,
    pub median_ms: f64,
    pub correctness: bool,
    pub workload_ok: bool,
    pub stats_rescan_notes: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct BenchSummary {
    pub cases: Vec<BenchCase>,
    pub ok: bool,
    pub workload_ok: bool,
    pub checked_zero_rescan: usize,
}

#[derive(Debug, Clone)]
pub struct CheckResult {
    pub id: String,
    pub title: String,
    pub requirement: Requirement,
    pub kind_label: String,
    pub status: Status,
    pub reasons: Vec<String>,
    pub commands: Vec<CommandRecord>,
    pub counts: Option<TestCounts>,
    pub duration_ms: u64,
    pub exit_code: Option<i32>,
    pub reason: Option<String>,
    pub bench: Option<BenchSummary>,
    pub deferred: bool,
}

#[derive(Debug, Clone)]
pub struct VersionInfo {
    pub head: Option<String>,
    pub branch: String,
    pub worktree_dirty: bool,
    pub index_dirty: bool,
    pub untracked_count: usize,
    pub repo_status: String,
}

#[derive(Debug, Clone)]
pub struct RunReport {
    pub report_dir: PathBuf,
    pub profile: Profile,
    pub mode_label: String,
    pub version: VersionInfo,
    pub scope: Scope,
    pub plan: Plan,
    pub build_commands: Vec<CommandRecord>,
    pub results: Vec<CheckResult>,
    pub status: Status,
    pub build_total_ms: u64,
    pub test_total_ms: u64,
    pub generated_unix: u64,
}

#[derive(Debug, Clone)]
struct ProcessResult {
    command: String,
    exit_code: Option<i32>,
    timed_out: bool,
    duration_ms: u64,
    spawn_error: Option<String>,
    stdout: Option<String>,
}

fn display_cmd(program: &str, args: &[String]) -> String {
    let mut out = program.to_string();
    for a in args {
        out.push(' ');
        if a.contains(' ') || a.contains('"') || a.contains('\\') {
            out.push_str(&format!("{a:?}"));
        } else {
            out.push_str(a);
        }
    }
    out
}

fn slug(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

#[cfg(unix)]
fn set_process_group(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
}

#[cfg(not(unix))]
fn set_process_group(_cmd: &mut Command) {}

fn kill_process_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-KILL", &format!("-{}", child.id())])
            .status();
    }
    let _ = child.kill();
}

fn run_process(
    program: &str,
    args: &[String],
    cwd: &Path,
    timeout: Duration,
    log_path: &Path,
    stdout_path: Option<&Path>,
) -> ProcessResult {
    run_process_env(program, args, cwd, timeout, log_path, stdout_path, &[])
}

fn run_process_env(
    program: &str,
    args: &[String],
    cwd: &Path,
    timeout: Duration,
    log_path: &Path,
    stdout_path: Option<&Path>,
    envs: &[(&str, &str)],
) -> ProcessResult {
    let command = display_cmd(program, args);
    let start = Instant::now();
    if let Some(parent) = log_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let log_file = match File::create(log_path) {
        Ok(f) => f,
        Err(e) => {
            return ProcessResult {
                command,
                exit_code: None,
                timed_out: false,
                duration_ms: start.elapsed().as_millis() as u64,
                spawn_error: Some(format!("无法创建日志文件 {}: {e}", log_path.display())),
                stdout: None,
            };
        }
    };
    let stderr_file = match log_file.try_clone() {
        Ok(f) => f,
        Err(e) => {
            return ProcessResult {
                command,
                exit_code: None,
                timed_out: false,
                duration_ms: start.elapsed().as_millis() as u64,
                spawn_error: Some(format!("无法复制日志句柄: {e}")),
                stdout: None,
            };
        }
    };
    let mut cmd = Command::new(program);
    cmd.current_dir(cwd).args(args);
    for (key, value) in envs {
        cmd.env(key, value);
    }
    if let Some(stdout_path) = stdout_path {
        if let Some(parent) = stdout_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        match File::create(stdout_path) {
            Ok(f) => {
                cmd.stdout(Stdio::from(f));
            }
            Err(e) => {
                return ProcessResult {
                    command,
                    exit_code: None,
                    timed_out: false,
                    duration_ms: start.elapsed().as_millis() as u64,
                    spawn_error: Some(format!(
                        "无法创建 stdout 文件 {}: {e}",
                        stdout_path.display()
                    )),
                    stdout: None,
                };
            }
        }
    } else {
        match log_file.try_clone() {
            Ok(f) => {
                cmd.stdout(Stdio::from(f));
            }
            Err(e) => {
                return ProcessResult {
                    command,
                    exit_code: None,
                    timed_out: false,
                    duration_ms: start.elapsed().as_millis() as u64,
                    spawn_error: Some(format!("无法复制 stdout 日志句柄: {e}")),
                    stdout: None,
                };
            }
        }
    }
    cmd.stderr(Stdio::from(stderr_file));
    set_process_group(&mut cmd);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = fs::write(log_path, format!("无法执行命令 {command}: {e}\n"));
            return ProcessResult {
                command,
                exit_code: None,
                timed_out: false,
                duration_ms: start.elapsed().as_millis() as u64,
                spawn_error: Some(format!("无法执行命令: {e}")),
                stdout: None,
            };
        }
    };

    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if start.elapsed() >= timeout {
                    timed_out = true;
                    kill_process_tree(&mut child);
                    break child.wait().ok();
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                kill_process_tree(&mut child);
                break child.wait().ok();
            }
        }
    };
    let duration_ms = start.elapsed().as_millis() as u64;
    if timed_out && let Ok(mut f) = fs::OpenOptions::new().append(true).open(log_path) {
        use std::io::Write;
        let _ = writeln!(
            f,
            "\n[guard] 命令超过 {} 秒，已终止进程组",
            timeout.as_secs()
        );
    }
    let exit_code = status.and_then(|s| s.code());
    let stdout = stdout_path
        .and_then(|p| fs::read_to_string(p).ok())
        .map(|s| s.to_string());
    ProcessResult {
        command,
        exit_code,
        timed_out,
        duration_ms,
        spawn_error: None,
        stdout,
    }
}

pub fn collect_version(root: &Path, scope: &Scope) -> VersionInfo {
    let head = scope
        .head_sha
        .clone()
        .or_else(|| git_text(root, &["rev-parse", "HEAD"]));
    let branch = git_text(root, &["branch", "--show-current"])
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "(detached)".into());
    let worktree_dirty = !git_ok(root, &["diff", "--quiet"]);
    let index_dirty = !git_ok(root, &["diff", "--cached", "--quiet"]);
    let untracked_count = scope.snapshot.untracked.len();
    let repo_status = if !worktree_dirty && !index_dirty && untracked_count == 0 {
        "clean".into()
    } else {
        format!(
            "dirty(worktree={worktree_dirty}, index={index_dirty}, untracked={untracked_count})"
        )
    };
    VersionInfo {
        head,
        branch,
        worktree_dirty,
        index_dirty,
        untracked_count,
        repo_status,
    }
}

fn git_text(root: &Path, args: &[&str]) -> Option<String> {
    Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn git_ok(root: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .is_ok_and(|o| o.status.success())
}

fn target_dir(root: &Path) -> PathBuf {
    if let Some(dir) = std::env::var_os("CARGO_TARGET_DIR") {
        let p = PathBuf::from(dir);
        if p.is_absolute() { p } else { root.join(p) }
    } else {
        root.join("target")
    }
}

pub fn create_report_dir(root: &Path) -> Result<PathBuf, String> {
    let unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let base = target_dir(root).join("guard");
    fs::create_dir_all(&base).map_err(|e| format!("创建报告目录 {} 失败: {e}", base.display()))?;
    let mut n = 0u32;
    loop {
        let name = if n == 0 {
            format!("run-{unix}-{}", std::process::id())
        } else {
            format!("run-{unix}-{}-{n}", std::process::id())
        };
        let dir = base.join(name);
        if !dir.exists() {
            fs::create_dir_all(&dir)
                .map_err(|e| format!("创建报告目录 {} 失败: {e}", dir.display()))?;
            fs::create_dir_all(dir.join("logs")).map_err(|e| e.to_string())?;
            return Ok(dir);
        }
        n += 1;
    }
}

fn kind_label(kind: &CheckKind) -> String {
    match kind {
        CheckKind::Fmt { .. } => "格式".into(),
        CheckKind::Clippy { .. } => "静态检查".into(),
        CheckKind::Layers => "分层".into(),
        CheckKind::Test(spec) => format!("测试组（{}）", spec.package),
        CheckKind::BenchQuick => "性能基准".into(),
        CheckKind::BenchEdit => "性能基准".into(),
        CheckKind::DocsDiff => "文档".into(),
        CheckKind::DocsLinks => "文档".into(),
        CheckKind::FlutterAnalyze | CheckKind::FlutterTest => "Flutter".into(),
    }
}

fn command_record(
    phase: &'static str,
    name: &str,
    command: &str,
    process: &ProcessResult,
    log_path: &Path,
    report_dir: &Path,
) -> CommandRecord {
    CommandRecord {
        phase,
        name: name.to_string(),
        command: command.to_string(),
        exit_code: process.exit_code,
        timed_out: process.timed_out,
        duration_ms: process.duration_ms,
        log_path: relative_to(report_dir, log_path),
        note: process.spawn_error.clone(),
    }
}

fn relative_to(base: &Path, path: &Path) -> Option<String> {
    path.strip_prefix(base)
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

fn log_last_line(log_path: &Path) -> Option<String> {
    let text = fs::read_to_string(log_path).ok()?;
    text.lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| {
            if line.chars().count() > 240 {
                format!("{}…", line.chars().take(240).collect::<String>())
            } else {
                line.to_string()
            }
        })
}

fn with_log_detail(reason: String, log_path: &Path) -> String {
    match log_last_line(log_path) {
        Some(detail) => format!("{reason}：{detail}"),
        None => reason,
    }
}

fn status_reason_for_process(process: &ProcessResult) -> Option<String> {
    if let Some(err) = &process.spawn_error {
        Some(format!("执行错误: {err}"))
    } else if process.timed_out {
        Some("超时（超过 120 秒上限）".into())
    } else if process.exit_code != Some(0) {
        Some(format!("退出码 {:?}", process.exit_code))
    } else {
        None
    }
}

pub fn execute(
    root: &Path,
    scope: &Scope,
    plan: &Plan,
    profile: Profile,
    version: VersionInfo,
) -> Result<RunReport, String> {
    let report_dir = create_report_dir(root)?;
    let logs_dir = report_dir.join("logs");
    let mut build_commands = Vec::new();
    let mut results = Vec::new();

    // 1. 测试/基准构建阶段：按目标去重，与测试运行分开计时。
    let mut build_outcomes: BTreeMap<String, (ProcessResult, String)> = BTreeMap::new();
    {
        let mut test_builds: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
        let mut need_bench_build = false;
        for item in &plan.items {
            if !profile_runs(profile, &item.kind) {
                continue;
            }
            match &item.kind {
                CheckKind::Test(spec) => {
                    let key = format!("{}|{}", spec.package, spec.cargo_args.join(" "));
                    let mut args = spec.build_args();
                    args.push("--no-run".into());
                    test_builds
                        .entry(key)
                        .or_insert((spec.package.clone(), args));
                }
                CheckKind::BenchQuick | CheckKind::BenchEdit => need_bench_build = true,
                _ => {}
            }
        }
        if need_bench_build {
            test_builds.insert(
                "bench-release".into(),
                (
                    "yinhe-bench".into(),
                    vec![
                        "build".into(),
                        "--locked".into(),
                        "--release".into(),
                        "-p".into(),
                        "yinhe-bench".into(),
                    ],
                ),
            );
        }
        let mut idx = 0usize;
        for (key, (name, args)) in &test_builds {
            idx += 1;
            let log_path = logs_dir.join(format!("build-{idx:02}-{}.log", slug(name)));
            let process = run_process(
                "cargo",
                args,
                root,
                Duration::from_secs(600),
                &log_path,
                None,
            );
            let mut record = command_record(
                "build",
                &format!("构建 {key}"),
                &process.command,
                &process,
                &log_path,
                &report_dir,
            );
            if record.exit_code != Some(0) && !record.timed_out {
                record.note = Some(match record.note.take() {
                    Some(existing) => existing,
                    None => with_log_detail("构建失败".into(), &log_path),
                });
            }
            build_commands.push(record);
            build_outcomes.insert(key.clone(), (process, name.clone()));
        }
    }

    let build_failed_reason = |spec: &TestSpec| -> Option<String> {
        let key = format!("{}|{}", spec.package, spec.cargo_args.join(" "));
        build_outcomes.get(&key).and_then(|(p, _)| {
            if p.spawn_error.is_some() || p.timed_out || p.exit_code != Some(0) {
                Some(
                    status_reason_for_process(p)
                        .unwrap_or_else(|| "构建失败".into())
                        .to_string(),
                )
            } else {
                None
            }
        })
    };
    let bench_build_failed = || -> Option<String> {
        build_outcomes.get("bench-release").and_then(|(p, _)| {
            if p.spawn_error.is_some() || p.timed_out || p.exit_code != Some(0) {
                Some(
                    status_reason_for_process(p)
                        .unwrap_or_else(|| "构建失败".into())
                        .to_string(),
                )
            } else {
                None
            }
        })
    };

    let mut total_test_ms = 0u64;
    for item in &plan.items {
        let mut result = CheckResult {
            id: item.id.clone(),
            title: item.title.clone(),
            requirement: item.requirement,
            kind_label: kind_label(&item.kind),
            status: Status::Passed,
            reasons: item.reasons.clone(),
            commands: Vec::new(),
            counts: None,
            duration_ms: 0,
            exit_code: None,
            reason: None,
            bench: None,
            deferred: false,
        };

        if !profile_runs(profile, &item.kind) {
            result.status = Status::Untested;
            result.deferred = true;
            result.reason = Some(profile_deferred_reason(profile).into());
            results.push(result);
            continue;
        }

        match &item.kind {
            CheckKind::Fmt { packages } => {
                let mut args = vec!["fmt".to_string(), "--check".into()];
                for p in packages {
                    args.push("-p".into());
                    args.push(p.clone());
                }
                let log_path = logs_dir.join(format!("{}.log", item.id));
                let process = run_process(
                    "cargo",
                    &args,
                    root,
                    Duration::from_secs(item.timeout_secs),
                    &log_path,
                    None,
                );
                finish_process_check(&mut result, item, &process, &log_path, &report_dir);
            }
            CheckKind::Clippy { packages } => {
                let mut args = vec!["clippy".to_string(), "--locked".into()];
                for p in packages {
                    args.push("-p".into());
                    args.push(p.clone());
                }
                let log_path = logs_dir.join(format!("{}.log", item.id));
                let process = run_process(
                    "cargo",
                    &args,
                    root,
                    Duration::from_secs(item.timeout_secs),
                    &log_path,
                    None,
                );
                finish_process_check(&mut result, item, &process, &log_path, &report_dir);
            }
            CheckKind::Layers => {
                let exe =
                    std::env::current_exe().map_err(|e| format!("读取当前 xtask 路径失败: {e}"))?;
                let args = vec!["layers".to_string(), "--check".into()];
                let log_path = logs_dir.join(format!("{}.log", item.id));
                let process = run_process(
                    &exe.to_string_lossy(),
                    &args,
                    root,
                    Duration::from_secs(item.timeout_secs),
                    &log_path,
                    None,
                );
                finish_process_check(&mut result, item, &process, &log_path, &report_dir);
            }
            CheckKind::DocsDiff => {
                let args = scope.diff_check_args.clone();
                let log_path = logs_dir.join(format!("{}.log", item.id));
                let process = run_process(
                    "git",
                    &args,
                    root,
                    Duration::from_secs(item.timeout_secs),
                    &log_path,
                    None,
                );
                finish_process_check(&mut result, item, &process, &log_path, &report_dir);
            }
            CheckKind::DocsLinks => {
                let start = Instant::now();
                let docs = scope.existing_doc_paths(root);
                let check = docs::check_markdown_links(root, &docs);
                result.duration_ms = start.elapsed().as_millis() as u64;
                result.exit_code = Some(if check.errors.is_empty() { 0 } else { 1 });
                total_test_ms += result.duration_ms;
                let log_path = logs_dir.join(format!("{}.log", item.id));
                let mut content = format!(
                    "检查 {} 个 Markdown 文件，链接/引用 {} 个，错误 {} 个\n",
                    docs.len(),
                    check.links_checked,
                    check.errors.len()
                );
                for e in &check.errors {
                    content.push_str(&format!("- {e}\n"));
                }
                let _ = fs::write(&log_path, content);
                result.commands.push(CommandRecord {
                    phase: "check",
                    name: item.title.clone(),
                    command: format!("内部 Markdown 链接检查（{} 个文件）", docs.len()),
                    exit_code: result.exit_code,
                    timed_out: false,
                    duration_ms: result.duration_ms,
                    log_path: relative_to(&report_dir, &log_path),
                    note: None,
                });
                if check.errors.is_empty() {
                    result.status = Status::Passed;
                    result.kind_label = format!("文档（{} 链接）", check.links_checked);
                } else {
                    result.status = Status::Failed;
                    result.reason = Some(format!(
                        "{} 个链接/引用目标不存在: {}",
                        check.errors.len(),
                        check.errors.join("；")
                    ));
                }
            }
            CheckKind::Test(spec) => {
                if let Some(reason) = build_failed_reason(spec) {
                    result.status = Status::Failed;
                    result.reason = Some(format!("构建失败，未运行测试: {reason}"));
                    results.push(result);
                    continue;
                }
                let args = spec.test_args();
                let log_path = logs_dir.join(format!("{}.log", item.id));
                // 测试线程与 Linux CI 默认 8 MiB 栈对齐；macOS 测试线程默认较低，
                // 调试构建下移动端场景用例的大栈帧会溢出，但生产线程栈限制不变。
                let process = run_process_env(
                    "cargo",
                    &args,
                    root,
                    Duration::from_secs(spec.timeout_secs),
                    &log_path,
                    None,
                    &[("RUST_MIN_STACK", "8388608")],
                );
                if let Some(err) = &process.spawn_error {
                    result.status = Status::Blocked;
                    result.reason = Some(format!("执行错误: {err}"));
                } else {
                    let text = fs::read_to_string(&log_path).unwrap_or_default();
                    let counts = parse_test_output(&text);
                    let (status, reason) = classify_test_result(
                        process.exit_code,
                        process.timed_out,
                        None,
                        &counts,
                        item.requirement,
                        spec.timeout_secs,
                    );
                    result.counts = Some(counts);
                    result.status = status;
                    result.reason = reason;
                }
                result.duration_ms = process.duration_ms;
                result.exit_code = process.exit_code;
                total_test_ms += process.duration_ms;
                result.commands.push(command_record(
                    "test",
                    &item.title,
                    &process.command,
                    &process,
                    &log_path,
                    &report_dir,
                ));
            }
            CheckKind::BenchQuick | CheckKind::BenchEdit => {
                if let Some(reason) = bench_build_failed() {
                    result.status = Status::Failed;
                    result.reason = Some(format!("release benchmark 构建失败: {reason}"));
                    results.push(result);
                    continue;
                }
                let mode = if matches!(item.kind, CheckKind::BenchQuick) {
                    "quick"
                } else {
                    "edit"
                };
                let args: Vec<String> = if mode == "quick" {
                    vec![
                        "run".into(),
                        "--locked".into(),
                        "--release".into(),
                        "-p".into(),
                        "yinhe-bench".into(),
                        "--".into(),
                        "quick".into(),
                        "--no-history".into(),
                        "--rounds".into(),
                        "3".into(),
                    ]
                } else {
                    vec![
                        "run".into(),
                        "--locked".into(),
                        "--release".into(),
                        "-p".into(),
                        "yinhe-bench".into(),
                        "--".into(),
                        "edit".into(),
                        "--rounds".into(),
                        "3".into(),
                    ]
                };
                let log_path = logs_dir.join(format!("{}.log", item.id));
                let stdout_path = logs_dir.join(format!("{}.stdout.json", item.id));
                let process = run_process(
                    "cargo",
                    &args,
                    root,
                    Duration::from_secs(item.timeout_secs),
                    &log_path,
                    Some(&stdout_path),
                );
                if let Some(err) = &process.spawn_error {
                    result.status = Status::Blocked;
                    result.reason = Some(format!("执行错误: {err}"));
                } else if process.timed_out {
                    result.status = Status::Failed;
                    result.reason = Some(format!("超时（超过 {} 秒上限）", item.timeout_secs));
                } else if process.exit_code != Some(0) {
                    result.status = Status::Failed;
                    result.reason = Some(format!("退出码 {:?}", process.exit_code));
                } else {
                    let out = process.stdout.clone().unwrap_or_default();
                    match validate_bench_output(&out, mode) {
                        Ok(summary) => {
                            result.status = Status::Passed;
                            result.reason = Some(format!(
                                "{} 个用例，correctness/workload 全部通过，{} 个 Undo/Redo 用例 stats_rescan_notes=0",
                                summary.cases.len(),
                                summary.checked_zero_rescan
                            ));
                            result.bench = Some(summary);
                        }
                        Err(e) => {
                            result.status = Status::Failed;
                            result.reason = Some(format!("benchmark 指标校验失败: {e}"));
                        }
                    }
                }
                result.duration_ms = process.duration_ms;
                result.exit_code = process.exit_code;
                total_test_ms += process.duration_ms;
                result.commands.push(command_record(
                    "bench",
                    &item.title,
                    &process.command,
                    &process,
                    &log_path,
                    &report_dir,
                ));
            }
            CheckKind::FlutterAnalyze | CheckKind::FlutterTest => {
                let flutter_dir = root.join("flutter");
                let args = vec![if matches!(item.kind, CheckKind::FlutterAnalyze) {
                    "analyze".to_string()
                } else {
                    "test".to_string()
                }];
                let log_path = logs_dir.join(format!("{}.log", item.id));
                let process = run_process(
                    "flutter",
                    &args,
                    &flutter_dir,
                    Duration::from_secs(item.timeout_secs),
                    &log_path,
                    None,
                );
                if process.spawn_error.is_some() {
                    result.status = Status::Blocked;
                    result.reason = Some("执行错误：未安装 flutter 或无法启动".into());
                } else {
                    finish_process_check(&mut result, item, &process, &log_path, &report_dir);
                }
            }
        }
        if result.status != Status::Untested || !result.deferred {
            // 非延后项的时长统一累计（检查项也计入总测试/检查时长）。
            if !matches!(
                item.kind,
                CheckKind::Test(_)
                    | CheckKind::BenchQuick
                    | CheckKind::BenchEdit
                    | CheckKind::DocsLinks
            ) {
                total_test_ms += result.duration_ms;
            }
        }
        results.push(result);
    }

    let status = compute_overall(&results);
    let build_total_ms: u64 = build_commands.iter().map(|c| c.duration_ms).sum();
    let generated_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Ok(RunReport {
        report_dir,
        profile,
        mode_label: scope_mode_label(scope),
        version,
        scope: scope.clone(),
        plan: plan.clone(),
        build_commands,
        results,
        status,
        build_total_ms,
        test_total_ms: total_test_ms,
        generated_unix,
    })
}

fn finish_process_check(
    result: &mut CheckResult,
    item: &PlanItem,
    process: &ProcessResult,
    log_path: &Path,
    report_dir: &Path,
) {
    result.duration_ms = process.duration_ms;
    result.exit_code = process.exit_code;
    result.commands.push(command_record(
        "check",
        &item.title,
        &process.command,
        process,
        log_path,
        report_dir,
    ));
    if let Some(err) = &process.spawn_error {
        result.status = Status::Blocked;
        result.reason = Some(format!("执行错误: {err}"));
    } else if process.timed_out {
        result.status = Status::Failed;
        result.reason = Some(format!("超时（超过 {} 秒上限）", item.timeout_secs));
    } else if process.exit_code != Some(0) {
        result.status = Status::Failed;
        result.reason = Some(with_log_detail(
            format!("退出码 {:?}", process.exit_code),
            log_path,
        ));
    } else {
        result.status = Status::Passed;
    }
}

pub fn blocked_for_snapshot(
    root: &Path,
    scope: &Scope,
    plan: &Plan,
    profile: Profile,
    version: VersionInfo,
    reason: &str,
) -> Result<RunReport, String> {
    let report_dir = create_report_dir(root)?;
    let results = plan
        .items
        .iter()
        .map(|item| CheckResult {
            id: item.id.clone(),
            title: item.title.clone(),
            requirement: item.requirement,
            kind_label: kind_label(&item.kind),
            status: Status::Blocked,
            reasons: item.reasons.clone(),
            commands: Vec::new(),
            counts: None,
            duration_ms: 0,
            exit_code: None,
            reason: Some(reason.to_string()),
            bench: None,
            deferred: false,
        })
        .collect();
    Ok(RunReport {
        report_dir,
        profile,
        mode_label: scope_mode_label(scope),
        version,
        scope: scope.clone(),
        plan: plan.clone(),
        build_commands: Vec::new(),
        results,
        status: Status::Blocked,
        build_total_ms: 0,
        test_total_ms: 0,
        generated_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    })
}

pub fn scope_mode_label(scope: &Scope) -> String {
    match scope.mode {
        super::ScopeMode::Worktree => "工作树（已暂存 + 未暂存 + 未跟踪）".into(),
        super::ScopeMode::Staged => "暂存区（index）".into(),
        super::ScopeMode::Base => "提交区间（--base）".into(),
    }
}

pub fn compute_overall(results: &[CheckResult]) -> Status {
    if results.is_empty() {
        return Status::NotApplicable;
    }
    let mut any_required_blocked = false;
    let mut any_required_untested = false;
    let mut any_executed = false;
    for r in results {
        if r.deferred {
            continue;
        }
        any_executed = true;
        match r.status {
            Status::Failed => return Status::Failed,
            Status::Blocked => any_required_blocked = true,
            Status::Untested => {
                if r.requirement == Requirement::Required {
                    any_required_untested = true;
                }
            }
            Status::Passed | Status::NotApplicable => {}
        }
    }
    if !any_executed {
        return Status::NotApplicable;
    }
    if any_required_blocked {
        Status::Blocked
    } else if any_required_untested {
        Status::Untested
    } else {
        Status::Passed
    }
}

/// 把一次测试进程结果分类为自由可测的通过/失败/受阻/未测。
/// 零命中、超时、执行错误、真实失败与跳过证据都不允许冒充成功。
pub fn classify_test_result(
    exit_code: Option<i32>,
    timed_out: bool,
    spawn_error: Option<&str>,
    counts: &TestCounts,
    requirement: Requirement,
    timeout_secs: u64,
) -> (Status, Option<String>) {
    if let Some(err) = spawn_error {
        return (Status::Blocked, Some(format!("执行错误: {err}")));
    }
    if timed_out {
        return (
            Status::Failed,
            Some(format!("超时（超过 {timeout_secs} 秒上限）")),
        );
    }
    if exit_code != Some(0) {
        return (
            Status::Failed,
            Some(format!(
                "退出码 {:?}（失败 {}，通过 {}）",
                exit_code, counts.failed, counts.passed
            )),
        );
    }
    if counts.suites == 0 || counts.passed == 0 {
        let reason = if counts.failed > 0 {
            format!("测试失败 {} 个", counts.failed)
        } else {
            format!(
                "零命中：过滤后没有实际执行的用例（passed=0, filtered_out={}）",
                counts.filtered_out
            )
        };
        return (Status::Failed, Some(reason));
    }
    if counts.failed > 0 {
        return (
            Status::Failed,
            Some(format!("测试失败 {} 个", counts.failed)),
        );
    }
    if !counts.skip_markers.is_empty() {
        let prefix = if requirement == Requirement::Conditional {
            "缺少样本或设备"
        } else {
            "必需项缺少样本或设备，存在跳过证据"
        };
        return (
            Status::Untested,
            Some(format!("{prefix}: {}", counts.skip_markers.join("；"))),
        );
    }
    (Status::Passed, None)
}

/// 解析 libtest 输出：每个 `test result:` 行分别累计，零命中与跳过证据显式记录。
pub fn parse_test_output(text: &str) -> TestCounts {
    let mut counts = TestCounts::default();
    for line in text.lines() {
        if let Some(pos) = line.find("test result:") {
            let rest = &line[pos + "test result:".len()..];
            counts.suites += 1;
            let mut tokens = rest.split(';');
            if let Some(first) = tokens.next() {
                // " ok. 5 passed"
                let first_trim = first.trim();
                let parts: Vec<&str> = first_trim.split_whitespace().collect();
                for pair in parts.windows(2) {
                    if pair[1] == "passed"
                        && let Ok(v) = pair[0].parse::<u64>()
                    {
                        counts.passed += v;
                    }
                    if pair[1] == "failed"
                        && let Ok(v) = pair[0].parse::<u64>()
                    {
                        counts.failed += v;
                    }
                }
            }
            for part in tokens {
                let parts: Vec<&str> = part.split_whitespace().collect();
                if parts.len() >= 2
                    && let Ok(v) = parts[0].parse::<u64>()
                {
                    match parts[1] {
                        "passed" => counts.passed += v,
                        "failed" => counts.failed += v,
                        "ignored" => counts.ignored += v,
                        "filtered" => counts.filtered_out += v,
                        _ => {}
                    }
                }
            }
        }
        if let Some(pos) = line.find("GUARD_SKIP:") {
            let marker = line[pos..].trim().to_string();
            if !counts.skip_markers.contains(&marker) {
                counts.skip_markers.push(marker);
            }
        } else if line.contains("MISSING MIDI SAMPLE") {
            let marker = line.trim().to_string();
            if !counts.skip_markers.contains(&marker) {
                counts.skip_markers.push(marker);
            }
        }
    }
    counts
}

/// 校验 yinhe-bench 的 JSON：ok、workload_ok、每个 case 正确性与工作量不变量，
/// 并检查 Undo/Redo 用例不能重扫整桶统计。禁止自动写基线（入口不带 baseline 参数）。
pub fn validate_bench_output(output: &str, mode: &str) -> Result<BenchSummary, String> {
    let json = json::parse(output).map_err(|e| format!("benchmark JSON 解析失败: {e}"))?;
    let ok = json
        .get("ok")
        .and_then(Json::as_bool)
        .ok_or_else(|| "benchmark JSON 缺少 ok 布尔字段".to_string())?;
    let workload_ok = json
        .get("workload_ok")
        .and_then(Json::as_bool)
        .ok_or_else(|| "benchmark JSON 缺少 workload_ok 布尔字段".to_string())?;
    if !ok {
        return Err("benchmark ok=false（正确性失败）".into());
    }
    if !workload_ok {
        return Err("benchmark workload_ok=false（工作量不变量失败）".into());
    }
    let cases_json = json
        .get("cases")
        .and_then(Json::as_array)
        .ok_or_else(|| "benchmark JSON 缺少 cases 数组".to_string())?;
    if cases_json.is_empty() {
        return Err("benchmark cases 为空（零用例不得通过）".into());
    }
    let mut cases = Vec::new();
    for (idx, case) in cases_json.iter().enumerate() {
        let name = case
            .get("case")
            .and_then(Json::as_str)
            .ok_or_else(|| format!("cases[{idx}] 缺少 case 名称"))?
            .to_string();
        let correctness = case
            .get("correctness")
            .and_then(Json::as_bool)
            .ok_or_else(|| format!("case {name} 缺少 correctness"))?;
        if !correctness {
            return Err(format!("case {name} correctness=false"));
        }
        let case_workload_ok = case
            .get("workload_ok")
            .and_then(Json::as_bool)
            .ok_or_else(|| format!("case {name} 缺少 workload_ok"))?;
        if !case_workload_ok {
            return Err(format!("case {name} workload_ok=false"));
        }
        let median_ms = case.get("median_ms").and_then(Json::as_f64).unwrap_or(0.0);
        let rescan = case
            .pointer("/workload/stats_rescan_notes")
            .and_then(Json::as_f64)
            .map(|v| v as u64);
        cases.push(BenchCase {
            name: name.clone(),
            median_ms,
            correctness,
            workload_ok: case_workload_ok,
            stats_rescan_notes: rescan,
        });
    }
    let has_case = |name: &str| cases.iter().any(|c| c.name == name);
    let required: &[&str] = if mode == "quick" {
        &[
            "undo_single_hotkey",
            "redo_single_hotkey",
            "redo_3000",
            "selection_materialize",
            "midi_export_1m",
            "midi_parse_1m",
        ]
    } else {
        &[
            "undo_single",
            "redo_single",
            "undo_single_hotkey",
            "redo_single_hotkey",
            "redo_3000",
            "selection_materialize",
            "move_single_commit",
        ]
    };
    for name in required {
        if !has_case(name) {
            return Err(format!("benchmark 缺少必需用例 {name}"));
        }
    }
    let mut checked_zero_rescan = 0usize;
    for case in &cases {
        if case.name.starts_with("undo_") || case.name.starts_with("redo_") {
            match case.stats_rescan_notes {
                Some(0) => checked_zero_rescan += 1,
                Some(v) => {
                    return Err(format!(
                        "case {} stats_rescan_notes={v}（Undo/Redo 不应重扫整桶统计）",
                        case.name
                    ));
                }
                None => {
                    return Err(format!(
                        "case {} 缺少 workload.stats_rescan_notes",
                        case.name
                    ));
                }
            }
        }
    }
    Ok(BenchSummary {
        cases,
        ok,
        workload_ok,
        checked_zero_rescan,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_test_counts_and_skip_markers() {
        let text = "\
running 3 tests
test a ... ok
GUARD_SKIP: 缺少 MIDI 样本: /tmp/a.mid
test result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 4 filtered out; finished in 0.01s
";
        let counts = parse_test_output(text);
        assert_eq!(counts.suites, 1);
        assert_eq!(counts.passed, 2);
        assert_eq!(counts.ignored, 1);
        assert_eq!(counts.filtered_out, 4);
        assert_eq!(counts.skip_markers.len(), 1);
    }

    #[test]
    fn detects_zero_hits_from_test_output() {
        let counts = parse_test_output(
            "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 7 filtered out; finished in 0.00s\n",
        );
        assert_eq!(counts.passed, 0);
        assert_eq!(counts.filtered_out, 7);
    }

    #[test]
    fn test_classification_rejects_zero_timeout_missing_sample_and_failure() {
        let ok_counts = TestCounts {
            suites: 1,
            passed: 2,
            ..Default::default()
        };
        assert_eq!(
            classify_test_result(Some(0), false, None, &ok_counts, Requirement::Required, 120).0,
            Status::Passed
        );
        let zero = TestCounts {
            suites: 1,
            filtered_out: 5,
            ..Default::default()
        };
        let (st, reason) =
            classify_test_result(Some(0), false, None, &zero, Requirement::Required, 120);
        assert_eq!(st, Status::Failed);
        assert!(reason.unwrap().contains("零命中"));

        let (st, reason) =
            classify_test_result(Some(0), true, None, &ok_counts, Requirement::Required, 120);
        assert_eq!(st, Status::Failed);
        assert!(reason.unwrap().contains("超时"));

        let (st, _) = classify_test_result(
            Some(101),
            false,
            None,
            &ok_counts,
            Requirement::Required,
            120,
        );
        assert_eq!(st, Status::Failed);

        let missing = TestCounts {
            suites: 1,
            passed: 2,
            skip_markers: vec!["GUARD_SKIP: 缺少 MIDI 样本".into()],
            ..Default::default()
        };
        let (st, reason) =
            classify_test_result(Some(0), false, None, &missing, Requirement::Required, 120);
        assert_eq!(st, Status::Untested);
        assert!(reason.unwrap().contains("缺少样本"));
        let (st, _) = classify_test_result(
            Some(0),
            false,
            None,
            &missing,
            Requirement::Conditional,
            120,
        );
        assert_eq!(st, Status::Untested);
        let (st, _) = classify_test_result(
            None,
            false,
            Some("command not found"),
            &ok_counts,
            Requirement::Required,
            120,
        );
        assert_eq!(st, Status::Blocked);
    }

    #[test]
    fn validates_bench_ok_and_rejects_bad_workload() {
        let good = r#"{"ok":true,"workload_ok":true,"cases":[
          {"case":"undo_single_hotkey","median_ms":1.0,"correctness":true,"workload_ok":true,"workload":{"stats_rescan_notes":0}},
          {"case":"redo_single_hotkey","median_ms":1.0,"correctness":true,"workload_ok":true,"workload":{"stats_rescan_notes":0}},
          {"case":"redo_3000","median_ms":2.0,"correctness":true,"workload_ok":true,"workload":{"stats_rescan_notes":0}},
          {"case":"selection_materialize","median_ms":3.0,"correctness":true,"workload_ok":true,"workload":{}},
          {"case":"midi_export_1m","median_ms":4.0,"correctness":true,"workload_ok":true,"workload":{}},
          {"case":"midi_parse_1m","median_ms":5.0,"correctness":true,"workload_ok":true,"workload":{}}
        ]}"#;
        let summary = validate_bench_output(good, "quick").expect("valid");
        assert_eq!(summary.cases.len(), 6);
        assert_eq!(summary.checked_zero_rescan, 3);

        let bad_rescan = good.replace(
            r#""case":"redo_3000","median_ms":2.0,"correctness":true,"workload_ok":true,"workload":{"stats_rescan_notes":0}"#,
            r#""case":"redo_3000","median_ms":2.0,"correctness":true,"workload_ok":true,"workload":{"stats_rescan_notes":9}"#,
        );
        assert!(validate_bench_output(&bad_rescan, "quick").is_err());

        let bad_correctness = good.replace(r#""correctness":true"#, r#""correctness":false"#);
        assert!(validate_bench_output(&bad_correctness, "quick").is_err());

        let missing = good.replace(r#""case":"midi_parse_1m""#, r#""case":"other""#);
        assert!(validate_bench_output(&missing, "quick").is_err());

        assert!(validate_bench_output("not json", "quick").is_err());
        assert!(
            validate_bench_output(r#"{"ok":true,"workload_ok":true,"cases":[]}"#, "quick").is_err()
        );
    }

    #[test]
    fn process_timeout_kills_child_and_reports_timeout() {
        let dir = std::env::temp_dir().join(format!("yinhe-guard-timeout-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("t.log");
        let res = run_process(
            "sleep",
            &["5".to_string()],
            &dir,
            Duration::from_millis(100),
            &log,
            None,
        );
        assert!(res.timed_out, "应超时: {res:?}");
        assert!(res.duration_ms < 3000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overall_status_requires_all_required_groups() {
        let base = CheckResult {
            id: "t".into(),
            title: "t".into(),
            requirement: Requirement::Required,
            kind_label: "测试".into(),
            status: Status::Passed,
            reasons: vec![],
            commands: vec![],
            counts: None,
            duration_ms: 0,
            exit_code: Some(0),
            reason: None,
            bench: None,
            deferred: false,
        };
        assert_eq!(compute_overall(std::slice::from_ref(&base)), Status::Passed);
        let mut failed = base.clone();
        failed.status = Status::Failed;
        assert_eq!(compute_overall(&[failed]), Status::Failed);
        let mut untested = base.clone();
        untested.status = Status::Untested;
        assert_eq!(compute_overall(&[untested.clone()]), Status::Untested);
        untested.requirement = Requirement::Conditional;
        assert_eq!(compute_overall(&[untested]), Status::Passed);
        let mut deferred = base;
        deferred.status = Status::Untested;
        deferred.deferred = true;
        assert_eq!(compute_overall(&[deferred]), Status::NotApplicable);
    }
}
