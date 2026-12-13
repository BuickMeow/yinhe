//! 可选的旁路检测。渲染线程只复制一份输入，子进程生命周期和通信由管理端负责。
use super::{
    HANDSHAKE_TIMEOUT, READY_MARKER,
    block_ipc::{BlockFrame, BlockTransport},
};
use crate::mix::plugin_instance::PluginEntry;
use std::{process::Command, sync::mpsc};
use yinhe_mixer::{InsertProcessor, PluginFormat};

pub(crate) struct Probe {
    ready: mpsc::Receiver<Result<BlockTransport, String>>,
    blocks: mpsc::Receiver<BlockFrame>,
    recycle: mpsc::SyncSender<BlockFrame>,
}

struct Tap {
    inner: Box<dyn InsertProcessor>,
    frames: usize,
    seq: u64,
    free: mpsc::Receiver<BlockFrame>,
    send: mpsc::SyncSender<BlockFrame>,
}

pub(crate) fn wrap(
    inner: Box<dyn InsertProcessor>,
    entry: &PluginEntry,
    rate: u32,
    frames: usize,
) -> (Box<dyn InsertProcessor>, Probe) {
    let (tx, ready) = mpsc::sync_channel(1);
    let entry = entry.clone();
    std::thread::spawn(move || {
        let result = (|| {
            let mut cmd = Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
            let format = match entry.format {
                PluginFormat::Clap => "clap",
                PluginFormat::Vst3 => "vst3",
                _ => return Err("仅检测外部效果器".into()),
            };
            cmd.arg("--isolate-effect")
                .arg(format)
                .arg(entry.path)
                .arg(entry.id)
                .arg(rate.to_string())
                .arg(frames.to_string());
            BlockTransport::spawn_with_ready(cmd, HANDSHAKE_TIMEOUT, READY_MARKER)
        })();
        let _ = tx.send(result);
    });
    channel(inner, frames, ready)
}

fn channel(
    inner: Box<dyn InsertProcessor>,
    frames: usize,
    ready: mpsc::Receiver<Result<BlockTransport, String>>,
) -> (Box<dyn InsertProcessor>, Probe) {
    let (send, blocks) = mpsc::sync_channel(1);
    let (recycle, free) = mpsc::sync_channel(1);
    let _ = recycle.try_send(BlockFrame {
        seq: 0,
        left: vec![0.; frames],
        right: vec![0.; frames],
    });
    (
        Box::new(Tap {
            inner,
            frames,
            seq: 0,
            free,
            send,
        }),
        Probe {
            ready,
            blocks,
            recycle,
        },
    )
}

impl Probe {
    pub(crate) fn ready(&self) -> Option<Result<BlockTransport, String>> {
        match self.ready.try_recv() {
            Ok(r) => Some(r),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err("宿主启动线程已退出".into())),
        }
    }
    pub(crate) fn pump(&self, t: &mut BlockTransport) -> Option<(u64, usize, std::time::Instant)> {
        let frame = self.blocks.try_recv().ok()?;
        let pending = t
            .send(frame.seq, &frame.left, &frame.right)
            .ok()
            .map(|()| (frame.seq, frame.left.len(), std::time::Instant::now()));
        let _ = self.recycle.try_send(frame);
        pending
    }
}

impl InsertProcessor for Tap {
    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        if left.len() == self.frames
            && right.len() == self.frames
            && let Ok(mut block) = self.free.try_recv()
        {
            block.left.copy_from_slice(left);
            block.right.copy_from_slice(right);
            block.seq = self.seq;
            self.seq = self.seq.wrapping_add(1);
            let _ = self.send.try_send(block);
        }
        self.inner.process(left, right);
    }
    fn max_block_frames(&self) -> usize {
        self.inner.max_block_frames()
    }
    fn reset(&mut self) {
        self.inner.reset()
    }
    fn flush_pending_params(&mut self, pos: u64) {
        self.inner.flush_pending_params(pos)
    }
    fn latency_samples(&self) -> u32 {
        self.inner.latency_samples()
    }
    fn handled_ccs(&self) -> &'static [u8] {
        self.inner.handled_ccs()
    }
    fn apply_cc(&mut self, cc: u8, v: f32) {
        self.inner.apply_cc(cc, v)
    }
    fn set_param(&mut self, id: u32, v: f64) {
        self.inner.set_param(id, v)
    }
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self.inner.into_any()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    struct Gain;
    impl InsertProcessor for Gain {
        fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
            for v in l.iter_mut().chain(r) {
                *v *= 2.0;
            }
        }
        fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
            self
        }
    }

    #[test]
    fn isolated_probe_copies_input_without_stalling_or_replacing_output() {
        let mut t = BlockTransport::spawn(Command::new("/bin/cat")).expect("cat");
        let (_, ready) = mpsc::sync_channel(1);
        let (mut tap, probe) = channel(Box::new(Gain), 2, ready);
        let mut left = [0.25, 0.5];
        let mut right = [-0.25, 0.0];
        tap.process(&mut left, &mut right);
        tap.process(&mut left, &mut right);
        assert_eq!(left, [1.0, 2.0]);
        assert_eq!(right, [-1.0, 0.0]);
        assert_eq!(probe.pump(&mut t).expect("入队").0, 0);
        let f = t.recv(std::time::Duration::from_secs(2)).expect("回帧");
        assert_eq!(f.left, [0.25, 0.5]);
        assert_eq!(f.right, [-0.25, 0.0]);
        tap.process(&mut left, &mut right);
        assert_eq!(probe.pump(&mut t).expect("复用").0, 1);
        assert!(tap.into_any().is::<Gain>());
    }
}
