//! 可选的进程隔离湿声（默认关闭）。
//!
//! 与旁路检测不同，这里子进程的处理结果会回混到总线：
//! - 渲染线程按固定块长把输入放进预分配的槽位，经有界 `crossbeam-channel`
//!   交给 IO 线程；只做 `try_send/try_recv`，不等待、不分配。
//! - 子进程回帧比输入延迟两块（一块周转 + 一块输出），因此
//!   [`latency_samples`](InsertProcessor::latency_samples) 报告 2×块长，由 PDC 对齐。
//! - 回帧未在块期限内到达、管道断开或子进程崩溃时，本块输出对应时间的干声，
//!   并把状态标记为不可用，由管理线程旁通槽位、保留工程引用。
//! - 工程状态在启动时经临时文件传给子进程；参数自动化经控制帧实时下发。
//!
//! 只在受信任的测试工程中开启（设置 `YIN_ISOLATE_WET_FRAMES` 为实际块长）。
use super::{HANDSHAKE_TIMEOUT, READY_MARKER, block_ipc};
use crate::mix::plugin_instance::PluginEntry;
use crossbeam_channel::{Receiver, Sender, TryRecvError, TrySendError, bounded, select};
use std::io::{BufRead, BufReader, BufWriter};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::Duration;
use yinhe_mixer::{InsertProcessor, PluginFormat};

const REQUEST_CAP: usize = 2;
const RESULT_CAP: usize = 2;
const CONTROL_CAP: usize = 256;
const RESPONSE_CAP: usize = 2;

/// 保存工程时向隔离宿主索要状态的最长等待。管理线程只在保存时等一次。
pub(crate) const STATE_TIMEOUT: Duration = Duration::from_millis(300);

const FAULT_NONE: u8 = 0;
const FAULT_DEADLINE: u8 = 1;
const FAULT_CLOSED: u8 = 2;

/// 渲染线程可见的状态（原子；管理线程据此决定旁通与提示）。
#[derive(Default)]
struct Status {
    ready: AtomicBool,
    fault: AtomicU8,
}

impl Status {
    fn fail(&self, fault: u8) {
        let _ = self
            .fault
            .compare_exchange(FAULT_NONE, fault, Ordering::AcqRel, Ordering::Acquire);
    }

    fn fault(&self) -> Option<&'static str> {
        match self.fault.load(Ordering::Acquire) {
            FAULT_DEADLINE => Some("隔离宿主未在块期限内回帧，已旁通"),
            FAULT_CLOSED => Some("隔离宿主异常退出，已旁通"),
            _ => None,
        }
    }
}

/// 一帧音频槽位（预分配，RT 只做拷贝与队列搬运）。
struct AudioSlot {
    seq: u64,
    left: Box<[f32]>,
    right: Box<[f32]>,
}

fn make_slot(frames: usize) -> AudioSlot {
    AudioSlot {
        seq: 0,
        left: vec![0.0; frames].into_boxed_slice(),
        right: vec![0.0; frames].into_boxed_slice(),
    }
}

/// 宿主 → 子进程的控制消息。
enum Control {
    Param(u32, f64),
    Reset,
    SaveState,
}

/// 渲染线程持有的队列端。
struct RtEnds {
    request_tx: Sender<AudioSlot>,
    free_rx: Receiver<AudioSlot>,
    result_rx: Receiver<AudioSlot>,
    result_free_tx: Sender<AudioSlot>,
    control_tx: Sender<Control>,
}

/// 后台 IO 线程持有的队列端。
struct PeerEnds {
    request_rx: Receiver<AudioSlot>,
    free_tx: Sender<AudioSlot>,
    result_tx: Sender<AudioSlot>,
    result_free_rx: Receiver<AudioSlot>,
    control_rx: Receiver<Control>,
}

fn channels(frames: usize) -> (RtEnds, PeerEnds) {
    let (request_tx, request_rx) = bounded(REQUEST_CAP);
    let (free_tx, free_rx) = bounded(REQUEST_CAP);
    let (result_tx, result_rx) = bounded(RESULT_CAP);
    let (result_free_tx, result_free_rx) = bounded(RESULT_CAP);
    let (control_tx, control_rx) = bounded(CONTROL_CAP);
    for _ in 0..REQUEST_CAP {
        let _ = free_tx.try_send(make_slot(frames));
    }
    let rt = RtEnds {
        request_tx,
        free_rx,
        result_rx,
        result_free_tx,
        control_tx,
    };
    for _ in 0..RESULT_CAP {
        let _ = rt.result_free_tx.try_send(make_slot(frames));
    }
    let peer = PeerEnds {
        request_rx,
        free_tx,
        result_tx,
        result_free_rx,
        control_rx,
    };
    (rt, peer)
}

/// 进程隔离湿声处理器：替换本进程的插件处理。
pub(crate) struct WetProcessor {
    inner: Box<dyn InsertProcessor>,
    bypass: Arc<AtomicBool>,
    status: Arc<Status>,
    frames: usize,
    rt: RtEnds,
    seq: u64,
    /// 已发送、等待回帧的块序号；同一时刻只允许一块在途。
    pending: Option<u64>,
    in_left: Vec<f32>,
    in_right: Vec<f32>,
    in_fill: usize,
    out_left: Vec<f32>,
    out_right: Vec<f32>,
    out_fill: usize,
    out_pos: usize,
    /// 上一块已完成块的干声（回帧迟到时输出它）。
    dry_left: Vec<f32>,
    dry_right: Vec<f32>,
    /// 已经回来的湿声（下一块完成时使用）。
    wet_left: Vec<f32>,
    wet_right: Vec<f32>,
    wet_ready: bool,
    /// 发送失败时保留的槽位（不丢回池子，避免下一次没有缓冲）。
    spare: Option<AudioSlot>,
}

impl WetProcessor {
    fn new(
        inner: Box<dyn InsertProcessor>,
        bypass: Arc<AtomicBool>,
        status: Arc<Status>,
        frames: usize,
        rt: RtEnds,
    ) -> Self {
        Self {
            inner,
            bypass,
            status,
            frames,
            rt,
            seq: 0,
            pending: None,
            in_left: vec![0.0; frames],
            in_right: vec![0.0; frames],
            in_fill: 0,
            out_left: vec![0.0; frames],
            out_right: vec![0.0; frames],
            out_fill: 0,
            out_pos: 0,
            dry_left: vec![0.0; frames],
            dry_right: vec![0.0; frames],
            wet_left: vec![0.0; frames],
            wet_right: vec![0.0; frames],
            wet_ready: false,
            spare: None,
        }
    }

    /// 非阻塞收帧；断开说明子进程退出或 IO 线程结束。
    fn drain_results(&mut self) {
        loop {
            match self.rt.result_rx.try_recv() {
                Ok(slot) => {
                    if self.pending == Some(slot.seq) {
                        self.wet_left.copy_from_slice(&slot.left);
                        self.wet_right.copy_from_slice(&slot.right);
                        self.wet_ready = true;
                        self.pending = None;
                    }
                    let _ = self.rt.result_free_tx.try_send(slot);
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    if self.status.ready.load(Ordering::Acquire) {
                        self.status.fail(FAULT_CLOSED);
                    }
                    return;
                }
            }
        }
    }

    /// 一块输入填满：先用湿声或干声准备下一块的输出，再发新块。
    fn complete_chunk(&mut self, suppress: bool) {
        self.drain_results();
        if self.wet_ready {
            self.out_left.copy_from_slice(&self.wet_left);
            self.out_right.copy_from_slice(&self.wet_right);
            self.wet_ready = false;
        } else {
            self.out_left.copy_from_slice(&self.dry_left);
            self.out_right.copy_from_slice(&self.dry_right);
        }
        self.out_fill = self.frames;
        self.out_pos = 0;
        self.dry_left.copy_from_slice(&self.in_left);
        self.dry_right.copy_from_slice(&self.in_right);
        if suppress {
            // 旁通/未就绪/已降级：不再发送，也不保留在途期望。
            self.pending = None;
            return;
        }
        if self.pending.is_some() {
            // 上一块在一个块期限内没有回来：隔离路径无法维持实时。
            self.status.fail(FAULT_DEADLINE);
            self.pending = None;
            return;
        }
        let slot = match self.spare.take() {
            Some(slot) => slot,
            None => match self.rt.free_rx.try_recv() {
                Ok(slot) => slot,
                Err(_) => return,
            },
        };
        let mut slot = slot;
        slot.seq = self.seq;
        slot.left.copy_from_slice(&self.in_left);
        slot.right.copy_from_slice(&self.in_right);
        match self.rt.request_tx.try_send(slot) {
            Ok(()) => {
                self.pending = Some(self.seq);
                self.seq = self.seq.wrapping_add(1);
            }
            Err(TrySendError::Full(slot)) | Err(TrySendError::Disconnected(slot)) => {
                self.spare = Some(slot);
            }
        }
    }
}

impl InsertProcessor for WetProcessor {
    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        if left.len() != right.len() {
            return;
        }
        self.drain_results();
        let bypassed = self.bypass.load(Ordering::Relaxed);
        let suppress =
            bypassed || !self.status.ready.load(Ordering::Acquire) || self.status.fault().is_some();
        for i in 0..left.len() {
            let in_l = left[i];
            let in_r = right[i];
            // 先出延迟后的湿声/干声，再补入当前样本；延迟恰好 2 块。
            if self.out_pos < self.out_fill {
                left[i] = self.out_left[self.out_pos];
                right[i] = self.out_right[self.out_pos];
                self.out_pos += 1;
            } else {
                left[i] = 0.0;
                right[i] = 0.0;
            }
            self.in_left[self.in_fill] = in_l;
            self.in_right[self.in_fill] = in_r;
            self.in_fill += 1;
            if self.in_fill == self.frames {
                self.in_fill = 0;
                self.complete_chunk(suppress);
            }
        }
    }

    fn max_block_frames(&self) -> usize {
        self.frames
    }

    fn reset(&mut self) {
        self.inner.reset();
        let _ = self.rt.control_tx.try_send(Control::Reset);
        self.in_fill = 0;
        self.out_fill = 0;
        self.out_pos = 0;
        self.pending = None;
        self.wet_ready = false;
        self.dry_left.fill(0.0);
        self.dry_right.fill(0.0);
        self.drain_results();
    }

    fn flush_pending_params(&mut self, _position_samples: u64) {
        // 参数在 set_param 时已直接下发；UI 队列由管理线程搬运。
    }

    fn latency_samples(&self) -> u32 {
        self.inner.latency_samples() + (self.frames as u32).saturating_mul(2)
    }

    fn handled_ccs(&self) -> &'static [u8] {
        self.inner.handled_ccs()
    }

    fn apply_cc(&mut self, cc: u8, v: f32) {
        self.inner.apply_cc(cc, v);
    }

    fn set_param(&mut self, id: u32, value: f64) {
        let _ = self.rt.control_tx.try_send(Control::Param(id, value));
    }

    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self.inner.into_any()
    }
}

/// 管理线程持有的隔离宿主（子进程监管 + 参数/状态通道）。
pub(crate) struct WetHandle {
    status: Arc<Status>,
    control: Sender<Control>,
    responses: Receiver<Vec<u8>>,
    spawned: Receiver<Result<WetIpc, String>>,
    ipc: Option<WetIpc>,
}

struct WetIpc {
    child: Child,
}

impl Drop for WetIpc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl WetHandle {
    /// 轮询启动/运行状态；Err = 需要旁通并提示的原因。
    pub(crate) fn poll(&mut self) -> Result<(), String> {
        if let Some(reason) = self.status.fault() {
            return Err(reason.into());
        }
        if let Some(ipc) = self.ipc.as_mut() {
            return match ipc.child.try_wait() {
                Ok(None) => Ok(()),
                Ok(Some(status)) => Err(format!("隔离宿主已退出（{status:?}）")),
                Err(e) => Err(format!("隔离宿主状态查询失败: {e}")),
            };
        }
        match self.spawned.try_recv() {
            Ok(Ok(ipc)) => {
                self.ipc = Some(ipc);
                Ok(())
            }
            Ok(Err(e)) => Err(e),
            Err(TryRecvError::Empty) => Ok(()),
            Err(TryRecvError::Disconnected) => Err("隔离宿主启动线程已退出".into()),
        }
    }

    /// 握手完成、可以搬运参数（UI 参数队列此时才开始出队）。
    pub(crate) fn ready(&self) -> bool {
        self.ipc.is_some() && self.status.fault().is_none()
    }

    /// 控制队列还有空间：UI 参数队列只在此时出队，避免搬运途中丢事件。
    pub(crate) fn can_forward(&self) -> bool {
        self.ipc.is_some() && !self.control.is_full()
    }

    pub(crate) fn forward_param(&self, id: u32, value: f64) {
        if self.ipc.is_none() {
            return;
        }
        let _ = self.control.try_send(Control::Param(id, value));
    }

    /// 向子进程索要当前插件状态（保存工程用）。超时或未就绪返回 None。
    pub(crate) fn save_state(&mut self) -> Option<Vec<u8>> {
        if self.ipc.is_none() || self.status.fault().is_some() {
            return None;
        }
        while self.responses.try_recv().is_ok() {}
        self.control.try_send(Control::SaveState).ok()?;
        self.responses.recv_timeout(STATE_TIMEOUT).ok()
    }
}

/// 启动隔离湿声宿主，返回渲染线程处理器和管理端句柄。
///
/// 握手在后台线程完成：启动期间处理器输出静音/干声，不阻塞 UI 线程。
pub(crate) fn wrap(
    inner: Box<dyn InsertProcessor>,
    entry: &PluginEntry,
    sample_rate: u32,
    frames: usize,
    state: Option<Vec<u8>>,
    bypass: Arc<AtomicBool>,
) -> (Box<dyn InsertProcessor>, WetHandle) {
    let (rt, peer) = channels(frames);
    let status = Arc::new(Status::default());
    let (spawned_tx, spawned) = bounded(1);
    let (response_tx, responses) = bounded(RESPONSE_CAP);
    let control = rt.control_tx.clone();

    let state_path = state.and_then(|bytes| match write_state_file(&bytes) {
        Ok(path) => Some(path),
        Err(e) => {
            tracing::warn!("隔离湿声初始状态写入失败，子进程按默认参数启动: {e}");
            None
        }
    });
    let entry = entry.clone();
    let status_bg = Arc::clone(&status);
    std::thread::spawn(move || {
        let result = spawn_child(&entry, sample_rate, frames, state_path.as_deref());
        match result {
            Ok((child, stdin, stdout)) => {
                let PeerEnds {
                    request_rx,
                    free_tx,
                    result_tx,
                    result_free_rx,
                    control_rx,
                } = peer;
                std::thread::spawn(move || writer_loop(stdin, request_rx, free_tx, control_rx));
                std::thread::spawn(move || {
                    reader_loop(stdout, frames, result_tx, result_free_rx, response_tx)
                });
                status_bg.ready.store(true, Ordering::Release);
                let _ = spawned_tx.send(Ok(WetIpc { child }));
            }
            Err(e) => {
                status_bg.fail(FAULT_CLOSED);
                let _ = spawned_tx.send(Err(e));
            }
        }
        if let Some(path) = state_path {
            let _ = std::fs::remove_file(path);
        }
    });

    let processor: Box<dyn InsertProcessor> = Box::new(WetProcessor::new(
        inner,
        bypass,
        Arc::clone(&status),
        frames,
        rt,
    ));
    let handle = WetHandle {
        status,
        control,
        responses,
        spawned,
        ipc: None,
    };
    (processor, handle)
}

fn write_state_file(bytes: &[u8]) -> std::io::Result<PathBuf> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("yinhe-isolate-{}-{n}.state", std::process::id()));
    std::fs::write(&path, bytes)?;
    Ok(path)
}

fn spawn_child(
    entry: &PluginEntry,
    sample_rate: u32,
    frames: usize,
    state_path: Option<&std::path::Path>,
) -> Result<(Child, ChildStdin, ChildStdout), String> {
    let exe = std::env::current_exe().map_err(|e| format!("无法定位自身可执行文件: {e}"))?;
    let format = match entry.format {
        PluginFormat::Clap => "clap",
        PluginFormat::Vst3 => "vst3",
        _ => return Err("仅隔离外部效果器".into()),
    };
    let mut cmd = Command::new(exe);
    cmd.arg("--isolate-effect")
        .arg(format)
        .arg(&entry.path)
        .arg(&entry.id)
        .arg(sample_rate.to_string())
        .arg(frames.to_string());
    if let Some(path) = state_path {
        cmd.arg(path);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("启动隔离宿主失败: {e}"))?;
    let stdin = child.stdin.take().ok_or("隔离宿主缺少 stdin")?;
    let stdout = child.stdout.take().ok_or("隔离宿主缺少 stdout")?;
    let stderr = child.stderr.take().ok_or("隔离宿主缺少 stderr")?;
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines() {
            let Ok(line) = line else { break };
            if line.contains(READY_MARKER) {
                let _ = ready_tx.send(true);
                return;
            }
        }
        let _ = ready_tx.send(false);
    });
    match ready_rx.recv_timeout(HANDSHAKE_TIMEOUT) {
        Ok(true) => Ok((child, stdin, stdout)),
        Ok(false) => {
            let _ = child.kill();
            let status = child.wait().ok();
            Err(format!("隔离宿主在就绪前退出（{status:?}）"))
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(format!("隔离宿主就绪握手超时（>{HANDSHAKE_TIMEOUT:?}）"))
        }
    }
}

fn param_payload(id: u32, value: f64) -> [u8; 12] {
    let mut payload = [0u8; 12];
    payload[..4].copy_from_slice(&id.to_le_bytes());
    payload[4..].copy_from_slice(&value.to_le_bytes());
    payload
}

fn writer_loop(
    stdin: ChildStdin,
    requests: Receiver<AudioSlot>,
    free: Sender<AudioSlot>,
    controls: Receiver<Control>,
) {
    let mut output = BufWriter::new(stdin);
    let mut pending_free: Option<AudioSlot> = None;
    loop {
        if let Some(slot) = pending_free.take() {
            match free.try_send(slot) {
                Ok(()) => {}
                Err(TrySendError::Full(slot)) => pending_free = Some(slot),
                Err(TrySendError::Disconnected(_)) => return,
            }
        }
        select! {
            recv(requests) -> msg => match msg {
                Ok(slot) => {
                    if block_ipc::write_frame(&mut output, slot.seq, &slot.left, &slot.right).is_err() {
                        break;
                    }
                    match free.try_send(slot) {
                        Ok(()) => {}
                        Err(TrySendError::Full(slot)) => pending_free = Some(slot),
                        Err(TrySendError::Disconnected(_)) => return,
                    }
                }
                Err(_) => break,
            },
            recv(controls) -> msg => match msg {
                Ok(control) => {
                    let ok = match control {
                        Control::Param(id, value) => block_ipc::write_control(
                            &mut output,
                            block_ipc::CTRL_PARAM,
                            &param_payload(id, value),
                        ),
                        Control::Reset => {
                            block_ipc::write_control(&mut output, block_ipc::CTRL_RESET, &[])
                        }
                        Control::SaveState => {
                            block_ipc::write_control(&mut output, block_ipc::CTRL_SAVE_STATE, &[])
                        }
                    };
                    if ok.is_err() {
                        break;
                    }
                }
                Err(_) => break,
            },
        }
        // 控制帧优先于下一块音频，避免参数晚一个块。
        while let Ok(control) = controls.try_recv() {
            let ok = match control {
                Control::Param(id, value) => block_ipc::write_control(
                    &mut output,
                    block_ipc::CTRL_PARAM,
                    &param_payload(id, value),
                ),
                Control::Reset => block_ipc::write_control(&mut output, block_ipc::CTRL_RESET, &[]),
                Control::SaveState => {
                    block_ipc::write_control(&mut output, block_ipc::CTRL_SAVE_STATE, &[])
                }
            };
            if ok.is_err() {
                return;
            }
        }
    }
}

fn reader_loop(
    stdout: ChildStdout,
    frames: usize,
    results: Sender<AudioSlot>,
    result_free: Receiver<AudioSlot>,
    responses: Sender<Vec<u8>>,
) {
    let mut input = BufReader::new(stdout);
    let mut spare: Option<AudioSlot> = None;
    loop {
        match block_ipc::read_packet(&mut input) {
            Ok(block_ipc::Packet::Audio(frame)) => {
                if frame.left.len() != frames || frame.right.len() != frames {
                    continue;
                }
                let mut slot = match spare.take() {
                    Some(slot) => slot,
                    None => match result_free.recv() {
                        Ok(slot) => slot,
                        Err(_) => return,
                    },
                };
                slot.seq = frame.seq;
                slot.left.copy_from_slice(&frame.left);
                slot.right.copy_from_slice(&frame.right);
                match results.try_send(slot) {
                    Ok(()) => {}
                    // 渲染线程没取走上一帧：这帧已过期，保留槽位复用。
                    Err(TrySendError::Full(slot)) | Err(TrySendError::Disconnected(slot)) => {
                        spare = Some(slot);
                    }
                }
            }
            Ok(block_ipc::Packet::Control { kind, payload }) => {
                if kind == block_ipc::CTRL_STATE {
                    let _ = responses.try_send(payload);
                }
            }
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::thread::JoinHandle;

    struct Pass;

    impl InsertProcessor for Pass {
        fn process(&mut self, _left: &mut [f32], _right: &mut [f32]) {}
        fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
            self
        }
    }

    fn run(
        processor: &mut dyn InsertProcessor,
        left: &[f32],
        right: &[f32],
    ) -> (Vec<f32>, Vec<f32>) {
        let mut l = left.to_vec();
        let mut r = right.to_vec();
        processor.process(&mut l, &mut r);
        (l, r)
    }

    fn processor(
        frames: usize,
        bypass: bool,
        ready: bool,
    ) -> (Box<WetProcessor>, PeerEnds, Arc<Status>) {
        let (rt, peer) = channels(frames);
        let status = Arc::new(Status::default());
        if ready {
            status.ready.store(true, Ordering::Release);
        }
        let processor = WetProcessor::new(
            Box::new(Pass),
            Arc::new(AtomicBool::new(bypass)),
            Arc::clone(&status),
            frames,
            rt,
        );
        (Box::new(processor), peer, status)
    }

    /// 子进程替身：按 gain 放大，参数控制帧可改 gain。
    fn echo_peer(peer: PeerEnds, mut gain: f32, delay: Duration) -> JoinHandle<()> {
        std::thread::spawn(move || {
            let apply_controls = |gain: &mut f32| {
                while let Ok(control) = peer.control_rx.try_recv() {
                    if let Control::Param(_, value) = control {
                        *gain = value as f32;
                    }
                }
            };
            loop {
                apply_controls(&mut gain);
                match peer.request_rx.recv_timeout(Duration::from_millis(5)) {
                    Ok(slot) => {
                        if !delay.is_zero() {
                            std::thread::sleep(delay);
                        }
                        apply_controls(&mut gain);
                        let Ok(mut out) = peer.result_free_rx.recv() else {
                            return;
                        };
                        out.seq = slot.seq;
                        for i in 0..slot.left.len() {
                            out.left[i] = slot.left[i] * gain;
                            out.right[i] = slot.right[i] * gain;
                        }
                        let _ = peer.result_tx.send(out);
                        let _ = peer.free_tx.send(slot);
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
                }
            }
        })
    }

    /// 湿声比输入晚两块返回；块内样本顺序不变。
    #[test]
    fn wet_output_arrives_two_chunks_late() {
        let (mut processor, peer, _status) = processor(2, false, true);
        let peer = echo_peer(peer, 2.0, Duration::ZERO);
        let first = run(&mut *processor, &[1.0, 2.0], &[0.5, 0.5]);
        assert_eq!(first.0, vec![0.0, 0.0], "第一块先输出静音");
        std::thread::sleep(Duration::from_millis(15));
        let second = run(&mut *processor, &[3.0, 4.0], &[0.5, 0.5]);
        assert_eq!(second.0, vec![0.0, 0.0], "第二块仍在周转");
        std::thread::sleep(Duration::from_millis(15));
        let third = run(&mut *processor, &[5.0, 6.0], &[0.5, 0.5]);
        assert_eq!(third.0, vec![2.0, 4.0], "第三块才是第一块的湿声");
        std::thread::sleep(Duration::from_millis(15));
        let fourth = run(&mut *processor, &[7.0, 8.0], &[0.5, 0.5]);
        assert_eq!(fourth.0, vec![6.0, 8.0], "第二块的湿声");
        drop(processor);
        let _ = peer.join();
    }

    /// 旁通：不发送，输出按同样的两块延迟给干声。
    #[test]
    fn bypass_outputs_delayed_dry() {
        let (mut processor, peer, _status) = processor(2, true, true);
        let peer = echo_peer(peer, 100.0, Duration::ZERO);
        assert_eq!(
            run(&mut *processor, &[1.0, 2.0], &[1.0, 2.0]).0,
            vec![0.0, 0.0]
        );
        assert_eq!(
            run(&mut *processor, &[3.0, 4.0], &[3.0, 4.0]).0,
            vec![0.0, 0.0]
        );
        assert_eq!(
            run(&mut *processor, &[5.0, 6.0], &[5.0, 6.0]).0,
            vec![1.0, 2.0],
            "干声同样延迟两块，避免相位错位"
        );
        assert_eq!(
            run(&mut *processor, &[7.0, 8.0], &[7.0, 8.0]).0,
            vec![3.0, 4.0]
        );
        drop(processor);
        let _ = peer.join();
    }

    /// 回帧超过一个块期限：标记不可用（管理线程随后旁通），后续只出干声。
    #[test]
    fn missed_deadline_degrades_to_dry() {
        let (mut processor, peer, status) = processor(2, false, true);
        let peer = echo_peer(peer, 100.0, Duration::from_millis(200));
        let first = run(&mut *processor, &[1.0, 2.0], &[1.0, 2.0]);
        assert_eq!(first.0, vec![0.0, 0.0]);
        std::thread::sleep(Duration::from_millis(20));
        let second = run(&mut *processor, &[3.0, 4.0], &[3.0, 4.0]);
        assert_eq!(second.0, vec![0.0, 0.0]);
        assert_eq!(status.fault(), Some("隔离宿主未在块期限内回帧，已旁通"));
        let third = run(&mut *processor, &[5.0, 6.0], &[5.0, 6.0]);
        assert_eq!(third.0, vec![1.0, 2.0], "降级后输出对应时间的干声");
        drop(processor);
        let _ = peer.join();
    }

    /// IO 线程退出（管道断开）→ 标记不可用。
    #[test]
    fn closed_peer_degrades() {
        let (mut processor, peer, status) = processor(2, false, true);
        drop(peer);
        let _ = run(&mut *processor, &[1.0, 2.0], &[1.0, 2.0]);
        assert_eq!(status.fault(), Some("隔离宿主异常退出，已旁通"));
    }

    /// 块长小于隔离块长（引擎分段）时：不足一块的调用继续累计，不越界。
    #[test]
    fn partial_blocks_keep_stream_alignment() {
        let (mut processor, peer, status) = processor(4, false, true);
        let peer = echo_peer(peer, 1.0, Duration::ZERO);
        let mut input = Vec::new();
        let mut output = Vec::new();
        for block in [
            vec![1.0],
            vec![2.0, 3.0],
            vec![4.0],
            vec![5.0, 6.0, 7.0, 8.0],
            vec![9.0, 10.0, 11.0, 12.0],
            vec![13.0, 14.0, 15.0, 16.0],
        ] {
            let out = run(&mut *processor, &block, &block).0;
            input.extend_from_slice(&block);
            output.extend_from_slice(&out);
            std::thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(input.len(), 16);
        assert_eq!(&output[..8], &[0.0; 8], "前两块是延迟填充");
        assert_eq!(&output[8..16], &input[..8], "之后是逐样本对齐的湿声");
        assert!(status.fault().is_none());
        drop(processor);
        let _ = peer.join();
    }

    /// 子进程退出由管理端轮询发现（崩溃降级的入口）。
    #[cfg(unix)]
    #[test]
    fn handle_reports_child_exit() {
        let child = Command::new("/bin/sh")
            .arg("-c")
            .arg("exit 3")
            .spawn()
            .expect("spawn child");
        let (control, _control_rx) = bounded(1);
        let (_response_tx, responses) = bounded(1);
        let (spawned_tx, spawned) = bounded(1);
        drop(spawned_tx);
        let mut handle = WetHandle {
            status: Arc::new(Status::default()),
            control,
            responses,
            spawned,
            ipc: Some(WetIpc { child }),
        };
        let mut seen = false;
        for _ in 0..50 {
            if handle.poll().is_err() {
                seen = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(seen, "子进程退出后应报告不可用");
    }

    /// 参数控制帧经队列下发到子进程；同块内按新值处理。
    #[test]
    fn params_are_forwarded_to_host() {
        let (mut processor, peer, _status) = processor(2, false, true);
        let peer = echo_peer(peer, 1.0, Duration::ZERO);
        processor.set_param(1, 0.5);
        std::thread::sleep(Duration::from_millis(20));
        run(&mut *processor, &[2.0, 2.0], &[2.0, 2.0]);
        std::thread::sleep(Duration::from_millis(15));
        run(&mut *processor, &[2.0, 2.0], &[2.0, 2.0]);
        std::thread::sleep(Duration::from_millis(15));
        let wet = run(&mut *processor, &[2.0, 2.0], &[2.0, 2.0]);
        assert_eq!(wet.0, vec![1.0, 1.0], "参数 0.5 已生效");
        drop(processor);
        let _ = peer.join();
    }
}
