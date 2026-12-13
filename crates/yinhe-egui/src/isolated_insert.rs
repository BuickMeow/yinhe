//! 隔离插入宿主的最小控制面骨架。
//!
//! 目标：把单个 insert 的插件实例交给子进程托管，宿主只做监督：
//! - 子进程启动后必须在预算内输出握手标记（BEGIN/JSON/END），否则 kill；
//! - 宿主可查询子进程是否仍在运行、是否异常退出；
//! - 超时/崩溃只影响该 insert（宿主随后标记“隔离不可用”并旁通），
//!   工程里的 InsertRef 原样保留，音频继续。
//!
//! 固定块长效果器子进程与旁路检测共用有界管道；真湿声回混见
//! [`wet`]（可选、默认关闭）。
#![allow(dead_code)]

pub(crate) mod effect;
pub(crate) mod probe;
pub(crate) mod wet;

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

/// 假插件处理循环：读入块、原样写回（identity）。
///
/// 用于验证「隔离宿主入口 + 块 IPC + 渲染侧非阻塞读取」整条链路，
/// 真实插件子进程只需把本函数替换为插件 process。
pub fn identity_loop(mut input: impl std::io::Read, mut output: impl std::io::Write) {
    loop {
        match block_ipc::read_frame(&mut input) {
            Ok(frame) => {
                if block_ipc::write_frame(&mut output, frame.seq, &frame.left, &frame.right)
                    .is_err()
                {
                    return;
                }
            }
            // EOF 或坏帧：宿主管道结束，正常退出循环。
            Err(_) => return,
        }
    }
}

/// 就绪标记（stderr）：应用二进制的隔离宿主入口输出。
pub const READY_MARKER: &str = "YIN_ISOLATE_READY";

/// 应用二进制的隔离宿主入口（当前为 identity 假插件）。
pub fn run_identity_host() {
    eprintln!("{READY_MARKER}");
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    identity_loop(stdin.lock(), stdout.lock());
}

/// 启动本应用二进制的 identity 隔离宿主（验证整条链路用）。
pub fn spawn_identity_host() -> Result<block_ipc::BlockTransport, String> {
    let exe = std::env::current_exe().map_err(|e| format!("无法定位自身可执行文件: {e}"))?;
    let mut cmd = Command::new(exe);
    cmd.arg("--isolate-identity");
    block_ipc::BlockTransport::spawn_with_ready(cmd, HANDSHAKE_TIMEOUT, READY_MARKER)
}

/// 把一次块 IPC 结果映射为降级判定：`None` = 健康；`Some(reason)` = 隔离不可用。
///
/// 机架据此调用 `mark_isolated_unavailable`：超时/崩溃只旁通该槽位，
/// 工程 InsertRef 不变。
pub fn verdict_for_block(
    result: &Result<block_ipc::BlockFrame, block_ipc::BlockError>,
) -> Option<&'static str> {
    use block_ipc::BlockError;
    match result {
        Ok(_) => None,
        Err(BlockError::Timeout) => Some("隔离宿主处理超时"),
        Err(BlockError::Closed) => Some("隔离宿主异常退出"),
        Err(BlockError::BadFrame(_)) => Some("隔离宿主返回坏帧"),
        Err(BlockError::Io(_)) => Some("隔离宿主管道错误"),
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

    /// 正常/超时/崩溃三类块 IPC 结果映射到「健康 / 隔离不可用」。
    #[test]
    fn block_verdicts_cover_normal_timeout_and_crash() {
        let ok: Result<block_ipc::BlockFrame, block_ipc::BlockError> = Ok(block_ipc::BlockFrame {
            seq: 0,
            left: vec![0.0],
            right: vec![0.0],
        });
        assert!(verdict_for_block(&ok).is_none());

        let timeout: Result<block_ipc::BlockFrame, block_ipc::BlockError> =
            Err(block_ipc::BlockError::Timeout);
        assert_eq!(verdict_for_block(&timeout), Some("隔离宿主处理超时"));

        let crash: Result<block_ipc::BlockFrame, block_ipc::BlockError> =
            Err(block_ipc::BlockError::Closed);
        assert_eq!(verdict_for_block(&crash), Some("隔离宿主异常退出"));
    }

    #[test]
    fn identity_loop_echoes_frames_until_eof() {
        let mut input = Vec::new();
        block_ipc::write_frame(&mut input, 1, &[0.5, -0.5], &[1.0, 2.0]).unwrap();
        block_ipc::write_frame(&mut input, 2, &[0.0], &[0.0]).unwrap();
        let mut output = Vec::new();
        identity_loop(std::io::Cursor::new(input), &mut output);
        let mut cursor = std::io::Cursor::new(output);
        for seq in [1u64, 2] {
            let f = block_ipc::read_frame(&mut cursor).expect("echo frame");
            assert_eq!(f.seq, seq);
        }
        assert!(
            block_ipc::read_frame(&mut cursor).is_err(),
            "EOF 后循环应结束"
        );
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

/// 块级 IPC 传输：长度前缀帧（seq + 通道数 + 采样数 + 左右声道）。
///
/// 最小切片先用子进程 stdin/stdout 管道验证「帧协议 + 顺序 + 超时」，
/// 后续可替换为共享内存实现，接口不变。每帧：
/// `seq:u64 | ch:u32(=2) | frames:u32 | (left:f32, right:f32) × frames`
pub mod block_ipc {
    use std::io::{Read, Write};
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    /// 单帧上限：宿主按此校验，防御坏帧造成巨量分配。
    pub const MAX_FRAMES: u32 = 65_536;

    /// 控制帧的序号标记（音频帧序号从 0 递增，不会到这里）。
    pub const CONTROL_SEQ: u64 = u64::MAX;
    /// 控制帧负载上限（保存的状态可能较大，仍然要防坏帧）。
    pub const MAX_CONTROL_BYTES: usize = 64 * 1024 * 1024;
    /// 参数事件：`id:u32 LE | value:f64 LE`。
    pub const CTRL_PARAM: u32 = 1;
    /// 重置插件内部状态。
    pub const CTRL_RESET: u32 = 2;
    /// 请求子进程把当前状态写回。
    pub const CTRL_SAVE_STATE: u32 = 3;
    /// 状态回传（子进程 → 宿主）。
    pub const CTRL_STATE: u32 = 4;

    /// 管道上的一帧：音频块或控制消息。
    pub enum Packet {
        Audio(BlockFrame),
        Control { kind: u32, payload: Vec<u8> },
    }

    #[derive(Debug)]
    pub enum BlockError {
        Timeout,
        Closed,
        BadFrame(String),
        Io(String),
    }

    pub struct BlockFrame {
        pub seq: u64,
        pub left: Vec<f32>,
        pub right: Vec<f32>,
    }

    pub struct BlockTransport {
        child: Child,
        tx: mpsc::SyncSender<BlockFrame>,
        free: mpsc::Receiver<BlockFrame>,
        rx: mpsc::Receiver<Result<BlockFrame, BlockError>>,
    }

    pub(crate) fn write_frame(
        w: &mut impl Write,
        seq: u64,
        left: &[f32],
        right: &[f32],
    ) -> std::io::Result<()> {
        let frames = left.len().min(right.len()) as u32;
        w.write_all(&seq.to_le_bytes())?;
        w.write_all(&2u32.to_le_bytes())?;
        w.write_all(&frames.to_le_bytes())?;
        for i in 0..frames as usize {
            w.write_all(&left[i].to_le_bytes())?;
            w.write_all(&right[i].to_le_bytes())?;
        }
        w.flush()
    }

    /// 写一个控制帧：`seq=CONTROL_SEQ | kind | 负载长度 | 负载字节`。
    pub(crate) fn write_control(
        w: &mut impl Write,
        kind: u32,
        payload: &[u8],
    ) -> std::io::Result<()> {
        let len = u32::try_from(payload.len())
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "控制负载过大"))?;
        w.write_all(&CONTROL_SEQ.to_le_bytes())?;
        w.write_all(&kind.to_le_bytes())?;
        w.write_all(&len.to_le_bytes())?;
        w.write_all(payload)?;
        w.flush()
    }

    /// 读一帧（音频或控制）。控制负载只在 IO/管理线程分配。
    pub(crate) fn read_packet(r: &mut impl Read) -> Result<Packet, BlockError> {
        let mut head = [0u8; 16];
        r.read_exact(&mut head).map_err(|_| BlockError::Closed)?;
        let (seq, tail) = head.split_at(8);
        let (kind, frames) = tail.split_at(4);
        let seq = u64::from_le_bytes(seq.try_into().map_err(|_| BlockError::Closed)?);
        let kind = u32::from_le_bytes(kind.try_into().map_err(|_| BlockError::Closed)?);
        let frames = u32::from_le_bytes(frames.try_into().map_err(|_| BlockError::Closed)?);
        if seq == CONTROL_SEQ {
            let len = frames as usize;
            if len > MAX_CONTROL_BYTES {
                return Err(BlockError::BadFrame(format!("控制负载过大 {len}")));
            }
            let mut payload = vec![0u8; len];
            r.read_exact(&mut payload).map_err(|_| BlockError::Closed)?;
            return Ok(Packet::Control { kind, payload });
        }
        let (left, right) = read_audio_body(r, kind, frames)?;
        Ok(Packet::Audio(BlockFrame { seq, left, right }))
    }

    fn read_audio_body(
        r: &mut impl Read,
        ch: u32,
        frames: u32,
    ) -> Result<(Vec<f32>, Vec<f32>), BlockError> {
        if ch != 2 || frames > MAX_FRAMES {
            return Err(BlockError::BadFrame(format!("ch={ch} frames={frames}")));
        }
        let mut left = vec![0f32; frames as usize];
        let mut right = vec![0f32; frames as usize];
        let mut buf = [0u8; 4];
        for i in 0..frames as usize {
            r.read_exact(&mut buf).map_err(|_| BlockError::Closed)?;
            left[i] = f32::from_le_bytes(buf);
            r.read_exact(&mut buf).map_err(|_| BlockError::Closed)?;
            right[i] = f32::from_le_bytes(buf);
        }
        Ok((left, right))
    }

    pub(crate) fn read_frame(r: &mut impl Read) -> Result<BlockFrame, BlockError> {
        match read_packet(r)? {
            Packet::Audio(frame) => Ok(frame),
            Packet::Control { .. } => Err(BlockError::BadFrame("期望音频帧，收到控制帧".into())),
        }
    }

    impl BlockTransport {
        /// 启动子进程（stdin/stdout 管道），后台线程解析返回帧。
        pub fn spawn(mut cmd: Command) -> Result<Self, String> {
            let mut child = cmd
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("启动块 IPC 子进程失败: {e}"))?;
            let stdin = child.stdin.take().ok_or("缺少 stdin")?;
            let stdout = child.stdout.take().ok_or("缺少 stdout")?;
            Self::connect(child, stdin, stdout)
        }

        /// 启动子进程并等待 stderr 上的就绪标记（握手不再占用音频管道）。
        ///
        /// 标记必须在预算内出现；否则 kill + wait 并返回错误。
        pub fn spawn_with_ready(
            mut cmd: Command,
            timeout: Duration,
            marker: &'static str,
        ) -> Result<Self, String> {
            let mut child = cmd
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| format!("启动隔离宿主失败: {e}"))?;
            let stdin = child.stdin.take().ok_or("缺少 stdin")?;
            let stdout = child.stdout.take().ok_or("缺少 stdout")?;
            let stderr = child.stderr.take().ok_or("缺少 stderr")?;
            let (ready_tx, ready_rx) = mpsc::channel();
            std::thread::spawn(move || {
                use std::io::BufRead;
                for line in std::io::BufReader::new(stderr).lines() {
                    let Ok(line) = line else { break };
                    if line.contains(marker) {
                        let _ = ready_tx.send(true);
                        return;
                    }
                }
                let _ = ready_tx.send(false);
            });
            match ready_rx.recv_timeout(timeout) {
                Ok(true) => {}
                Ok(false) => {
                    let _ = child.kill();
                    let status = child.wait().ok();
                    return Err(format!("隔离宿主在就绪前退出（{status:?}）"));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("隔离宿主就绪握手超时（>{timeout:?}）"));
                }
            }
            Self::connect(child, stdin, stdout)
        }

        // 子进程不读 stdin 时只阻塞写线程。发送者借用唯一预分配块，
        // 队列满时立即返回，响应也有界，避免异常宿主持续输出耗尽内存。
        fn connect(
            child: Child,
            stdin: std::process::ChildStdin,
            stdout: std::process::ChildStdout,
        ) -> Result<Self, String> {
            let (tx, requests) = mpsc::sync_channel::<BlockFrame>(1);
            let (recycle, free) = mpsc::sync_channel(1);
            recycle
                .send(BlockFrame {
                    seq: 0,
                    left: Vec::with_capacity(MAX_FRAMES as usize),
                    right: Vec::with_capacity(MAX_FRAMES as usize),
                })
                .map_err(|_| "隔离宿主发送缓冲初始化失败")?;
            let (results, rx) = mpsc::sync_channel(1);
            let errors = results.clone();
            std::thread::spawn(move || {
                let mut writer = std::io::BufWriter::new(stdin);
                for frame in requests {
                    if let Err(e) = write_frame(&mut writer, frame.seq, &frame.left, &frame.right) {
                        let _ = errors.send(Err(BlockError::Io(e.to_string())));
                        break;
                    }
                    if recycle.send(frame).is_err() {
                        break;
                    }
                }
            });
            std::thread::spawn(move || {
                let mut reader = std::io::BufReader::new(stdout);
                loop {
                    let frame = read_frame(&mut reader);
                    let failed = frame.is_err();
                    if results.send(frame).is_err() || failed {
                        break;
                    }
                }
            });
            Ok(Self {
                child,
                tx,
                free,
                rx,
            })
        }

        /// 非阻塞取一块：None = 暂时没有结果（渲染线程不得等待）。
        pub fn try_recv(&self) -> Option<Result<BlockFrame, BlockError>> {
            self.rx.try_recv().ok()
        }

        /// 发送一块（宿主块率调用）。
        pub fn send(&mut self, seq: u64, left: &[f32], right: &[f32]) -> Result<(), BlockError> {
            if left.len() != right.len() || left.len() > MAX_FRAMES as usize {
                return Err(BlockError::BadFrame("左右声道长度不匹配或块过大".into()));
            }
            let mut frame = self.free.try_recv().map_err(|e| match e {
                mpsc::TryRecvError::Empty => BlockError::Timeout,
                mpsc::TryRecvError::Disconnected => BlockError::Closed,
            })?;
            frame.seq = seq;
            frame.left.clear();
            frame.right.clear();
            frame.left.extend_from_slice(left);
            frame.right.extend_from_slice(right);
            self.tx.try_send(frame).map_err(|_| BlockError::Closed)
        }

        /// 在预算内取回一块；超时用于判定宿主卡死。
        pub fn recv(&self, timeout: Duration) -> Result<BlockFrame, BlockError> {
            match self.rx.recv_timeout(timeout) {
                Ok(frame) => frame,
                Err(mpsc::RecvTimeoutError::Timeout) => Err(BlockError::Timeout),
                Err(mpsc::RecvTimeoutError::Disconnected) => Err(BlockError::Closed),
            }
        }

        /// 子进程是否已退出。
        pub fn exited(&mut self) -> bool {
            matches!(self.child.try_wait(), Ok(Some(_)))
        }

        pub fn shutdown(self) {
            drop(self);
        }
    }

    impl Drop for BlockTransport {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// 判断一次收发是否超过预算（调用方用于标记隔离不可用）。
    pub fn over_budget(started: Instant, budget: Duration) -> bool {
        started.elapsed() > budget
    }

    #[cfg(unix)]
    #[cfg(test)]
    mod tests {
        use super::*;

        fn cat() -> Command {
            Command::new("/bin/cat")
        }

        fn sh(body: &str) -> Command {
            let mut c = Command::new("/bin/sh");
            c.arg("-c").arg(body);
            c
        }

        #[test]
        fn identity_child_echoes_blocks_in_order() {
            let mut t = BlockTransport::spawn(cat()).expect("spawn cat");
            for seq in 0..3u64 {
                let left = vec![seq as f32 + 0.5, 1.0];
                let right = vec![-1.0, 2.0];
                t.send(seq, &left, &right).expect("send");
                let f = t.recv(Duration::from_secs(2)).expect("recv");
                assert_eq!(f.seq, seq);
                assert_eq!(f.left, left);
                assert_eq!(f.right, right);
            }
            t.shutdown();
        }

        fn ready_sh(body: &str) -> Command {
            let mut c = Command::new("/bin/sh");
            c.arg("-c").arg(body);
            c
        }

        #[test]
        fn ready_marker_on_stderr_then_echo_blocks() {
            let mut t = BlockTransport::spawn_with_ready(
                ready_sh("echo YIN_READY >&2; exec cat"),
                Duration::from_secs(2),
                "YIN_READY",
            )
            .expect("应就绪");
            t.send(7, &[0.25, -0.25], &[1.0, 2.0]).expect("send");
            let f = t.recv(Duration::from_secs(2)).expect("recv");
            assert_eq!(f.seq, 7);
            assert_eq!(f.left, vec![0.25, -0.25]);
            t.shutdown();
        }

        #[test]
        fn ready_timeout_kills_child() {
            let err = BlockTransport::spawn_with_ready(
                ready_sh("sleep 30"),
                Duration::from_millis(150),
                "YIN_READY",
            )
            .map(|t| t.shutdown())
            .expect_err("应超时");
            assert!(err.contains("超时"), "{err}");
        }

        #[test]
        fn exit_before_ready_is_reported() {
            let err = BlockTransport::spawn_with_ready(
                ready_sh("exit 4"),
                Duration::from_secs(2),
                "YIN_READY",
            )
            .map(|t| t.shutdown())
            .expect_err("应失败");
            assert!(err.contains("就绪前退出"), "{err}");
        }

        #[test]
        fn silent_child_times_out() {
            let mut t = BlockTransport::spawn(sh("sleep 30")).expect("spawn sleep");
            t.send(0, &[0.0; 8], &[0.0; 8]).expect("send");
            let started = Instant::now();
            match t.recv(Duration::from_millis(150)) {
                Err(BlockError::Timeout) => {}
                _ => panic!("应超时"),
            }
            assert!(
                !over_budget(started, Duration::from_secs(3)),
                "超时要及时返回"
            );
            t.shutdown();
        }

        #[test]
        fn stalled_reader_cannot_block_sender() {
            let mut t = BlockTransport::spawn(sh("exec sleep 5")).expect("spawn");
            let samples = vec![0.25; MAX_FRAMES as usize];
            assert!(matches!(
                t.send(0, &samples, &[]),
                Err(BlockError::BadFrame(_))
            ));
            let start = Instant::now();
            t.send(1, &samples, &samples).expect("first block");
            assert!(matches!(
                t.send(2, &samples, &samples),
                Err(BlockError::Timeout)
            ));
            assert!(start.elapsed() < Duration::from_secs(1));
        }

        #[test]
        fn control_frames_roundtrip_and_audio_reader_rejects_them() {
            let mut buf = Vec::new();
            write_control(&mut buf, CTRL_PARAM, &[1, 2, 3]).unwrap();
            let mut cursor = std::io::Cursor::new(buf.clone());
            match read_packet(&mut cursor).unwrap() {
                Packet::Control { kind, payload } => {
                    assert_eq!(kind, CTRL_PARAM);
                    assert_eq!(payload, vec![1, 2, 3]);
                }
                Packet::Audio(_) => panic!("应为控制帧"),
            }
            let mut cursor = std::io::Cursor::new(buf);
            assert!(matches!(
                read_frame(&mut cursor),
                Err(BlockError::BadFrame(_))
            ));
        }

        #[test]
        fn crashing_child_reports_closed() {
            let mut t = BlockTransport::spawn(sh("exit 3")).expect("spawn exit");
            match t.recv(Duration::from_secs(2)) {
                Err(BlockError::Closed) => {}
                _ => panic!("应报告关闭"),
            }
            assert!(t.exited());
        }
    }
}
