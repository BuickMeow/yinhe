//! 隔离插入宿主的最小控制面骨架。
//!
//! 目标：把单个 insert 的插件实例交给子进程托管，宿主只做监督：
//! - 子进程启动后必须在预算内输出握手标记（BEGIN/JSON/END），否则 kill；
//! - 宿主可查询子进程是否仍在运行、是否异常退出；
//! - 超时/崩溃只影响该 insert（宿主随后标记“隔离不可用”并旁通），
//!   工程里的 InsertRef 原样保留，音频继续。
//!
//! 当前只实现控制面（spawn + 握手 + 状态）；音频块级 IPC（共享内存 ring）
//! 是下一个独立小步，未在本模块承诺。
//!
//! 控制面已由单测覆盖，但生产机架尚未接入，因此暂时允许 dead_code。
#![allow(dead_code)]

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use yinhe_mixer::PluginFormat;

/// 握手标记：子进程在标记之间输出一段 JSON。
pub const BEGIN: &str = "###YINHE_ISOLATE_BEGIN###";
pub const END: &str = "###YINHE_ISOLATE_END###";

/// 子进程当前状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostState {
    Running,
    Exited(Option<i32>),
    /// `try_wait` 出错，视为不可用。
    Unknown,
}

/// 一个已握手的隔离插入宿主。
pub struct IsolatedInsertHost {
    child: Child,
    pub format: PluginFormat,
    pub path: PathBuf,
    pub plugin_id: String,
    /// 子进程握手时输出的 JSON（当前为诊断信息，不含音频）。
    pub handshake: Vec<u8>,
}

impl IsolatedInsertHost {
    /// 启动并等待握手；超时/提前退出都返回 Err（子进程已被回收）。
    pub fn spawn(
        mut cmd: Command,
        timeout: Duration,
        format: PluginFormat,
        path: PathBuf,
        plugin_id: String,
    ) -> Result<Self, String> {
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("启动隔离宿主失败: {e}"))?;
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("隔离宿主缺少 stdout 管道".into());
        };
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut payload = Vec::new();
            let mut in_body = false;
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if line.trim() == BEGIN {
                    in_body = true;
                    continue;
                }
                if line.trim() == END {
                    let _ = tx.send(Ok(payload));
                    return;
                }
                if in_body {
                    payload.extend_from_slice(line.as_bytes());
                    payload.push(b'\n');
                }
            }
            let _ = tx.send(Err("隔离宿主在握手前结束输出".to_string()));
        });
        match rx.recv_timeout(timeout) {
            Ok(Ok(payload)) => Ok(Self {
                child,
                format,
                path,
                plugin_id,
                handshake: payload,
            }),
            Ok(Err(e)) => {
                let status = child.wait().ok();
                Err(format!("{e}（{status:?}）"))
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(format!("隔离宿主握手超时（>{timeout:?}）"))
            }
        }
    }

    /// 采样一次状态；`Exited` 表示宿主已不可用（崩溃或正常退出）。
    pub fn state(&mut self) -> HostState {
        match self.child.try_wait() {
            Ok(None) => HostState::Running,
            Ok(Some(status)) => HostState::Exited(status.code()),
            Err(_) => HostState::Unknown,
        }
    }

    /// 主动关闭并回收。
    pub fn shutdown(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 等待宿主完成握手的预算（插件加载可能较慢，留足时间）。
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// 便于调用方判断“启动到现在是否超预算”。
pub fn timed_out(started: Instant, budget: Duration) -> bool {
    started.elapsed() > budget
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use super::*;

    fn script(body: &str) -> Command {
        let mut c = Command::new("/bin/sh");
        c.arg("-c").arg(body);
        c
    }

    fn spawn_sh(body: &str, timeout: Duration) -> Result<IsolatedInsertHost, String> {
        IsolatedInsertHost::spawn(
            script(body),
            timeout,
            PluginFormat::Clap,
            PathBuf::from("/plugins/x.clap"),
            "x-id".into(),
        )
    }

    #[test]
    fn handshake_succeeds_and_host_stays_running() {
        let body = format!("printf '{}\nOK\n{}\n'; sleep 30", BEGIN, END);
        let mut host = spawn_sh(&body, Duration::from_secs(5)).expect("握手应成功");
        assert!(host.handshake.windows(2).any(|w| w == b"OK"));
        assert_eq!(host.state(), HostState::Running);
        host.shutdown();
    }

    #[test]
    fn handshake_timeout_kills_child() {
        let started = Instant::now();
        let err = match spawn_sh("sleep 30", Duration::from_millis(150)) {
            Ok(host) => {
                host.shutdown();
                panic!("应超时");
            }
            Err(e) => e,
        };
        assert!(err.contains("超时"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(3), "超时要及时回收");
    }

    #[test]
    fn crash_before_handshake_reports_exit() {
        let err = match spawn_sh("exit 3", Duration::from_secs(5)) {
            Ok(host) => {
                host.shutdown();
                panic!("应失败");
            }
            Err(e) => e,
        };
        assert!(err.contains("握手前结束"), "{err}");
    }
}
