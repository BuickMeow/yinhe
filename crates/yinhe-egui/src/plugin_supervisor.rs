//! 插件子进程监督器：超时可杀、崩溃可识别、结果（stdout + 退出码）回传。
//!
//! 从插件扫描里抽出，供「扫描」与后续「隔离进程」共用：
//! - 正常退出：返回退出码与完整 stdout；
//! - 超时：kill + wait，返回 `TimedOut`，绝不让调用方永久阻塞；
//! - 等待失败：返回错误文本，由调用方转成插件条目的 error。
//!
//! stdout 用独立线程读完，避免插件大量噪声输出塞满管道造成死锁。

use std::io::Read;
use std::process::{Child, ExitStatus};
use std::time::{Duration, Instant};

/// 子进程结束方式。
pub enum SupervisedResult {
    /// 正常退出（成功/失败由 `ExitStatus` 判断）。
    Exited(ExitStatus),
    /// 超过预算，已 kill 并回收。
    TimedOut,
    /// `try_wait` 出错；子进程已尽力回收。
    WaitFailed(String),
}

pub struct SupervisedOutput {
    pub stdout: Vec<u8>,
    pub result: SupervisedResult,
}

/// 轮询间隔：插件扫描/隔离进程都不追求毫秒级回收。
const POLL: Duration = Duration::from_millis(50);

/// 监督一个已 spawn 的子进程（要求 stdout piped）。
pub fn supervise(mut child: Child, timeout: Duration) -> SupervisedOutput {
    let mut stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(s) = stdout.as_mut() {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });
    let deadline = Instant::now() + timeout;
    let result = loop {
        match child.try_wait() {
            Ok(Some(status)) => break SupervisedResult::Exited(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break SupervisedResult::TimedOut;
                }
                std::thread::sleep(POLL);
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                break SupervisedResult::WaitFailed(e.to_string());
            }
        }
    };
    let stdout = reader.join().unwrap_or_default();
    SupervisedOutput { stdout, result }
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    fn sh(script: &str) -> Child {
        Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn /bin/sh")
    }

    #[test]
    fn normal_exit_returns_stdout_and_status() {
        let out = supervise(
            sh("printf 'BEGIN\\n{\"plugins\":[]}\\nEND\\n'"),
            Duration::from_secs(5),
        );
        match out.result {
            SupervisedResult::Exited(status) => assert!(status.success()),
            _ => panic!("应正常退出"),
        }
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("BEGIN") && text.contains("END"));
    }

    #[test]
    fn timeout_kills_child() {
        let started = Instant::now();
        let out = supervise(sh("sleep 10"), Duration::from_millis(150));
        assert!(matches!(out.result, SupervisedResult::TimedOut));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "超时必须及时回收，不能睡满脚本时长"
        );
    }

    #[test]
    fn crash_returns_nonzero_exit_code() {
        let out = supervise(sh("exit 3"), Duration::from_secs(5));
        match out.result {
            SupervisedResult::Exited(status) => assert_eq!(status.code(), Some(3)),
            _ => panic!("应以退出码 3 结束"),
        }
    }
}
