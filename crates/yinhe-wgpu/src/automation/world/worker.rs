//! 世界曲线后台构建 worker：全应用单一构建线程 + 有界队列 + 取消跳过。
//!
//! 后台预取每个 panel 最多一个在途请求；面板重置/切文档/同步重建时会
//! 设置请求的取消标记。尚未开始的排队任务出队时直接跳过，避免过时快照
//! 占用 CPU；队列本身有界，堆积时拒绝新请求，由 UI 下一帧重试。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, OnceLock};

/// 排队任务上限。每个任务持有窗口事件输入副本，必须有界。
const QUEUE_CAPACITY: usize = 4;

type CurveJobRun = Box<dyn FnOnce() + Send + 'static>;

struct CurveJob {
    cancel: Arc<AtomicBool>,
    run: CurveJobRun,
}

#[derive(Default)]
struct WorkerCounters {
    submitted: AtomicU64,
    rejected_full: AtomicU64,
    executed: AtomicU64,
    skipped_cancelled: AtomicU64,
    queued: AtomicU64,
}

/// 世界曲线后台 worker 的累计观测值。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CurveWorkerStats {
    pub submitted: u64,
    pub rejected_full: u64,
    pub executed: u64,
    pub skipped_cancelled: u64,
    pub queued: u64,
}

pub(super) struct CurveWorker {
    tx: SyncSender<CurveJob>,
    capacity: usize,
    counters: Arc<WorkerCounters>,
}

impl CurveWorker {
    fn spawn(capacity: usize, name: &str) -> Option<Self> {
        let (tx, rx) = mpsc::sync_channel::<CurveJob>(capacity);
        let counters = Arc::new(WorkerCounters::default());
        let worker_counters = Arc::clone(&counters);
        std::thread::Builder::new()
            .name(name.into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    worker_counters.queued.fetch_sub(1, Ordering::Relaxed);
                    if job.cancel.load(Ordering::Acquire) {
                        worker_counters
                            .skipped_cancelled
                            .fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    // 捕获异常，保证单次构建失败不会杀死 worker。
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job.run));
                    worker_counters.executed.fetch_add(1, Ordering::Relaxed);
                }
            })
            .ok()?;
        Some(Self {
            tx,
            capacity,
            counters,
        })
    }

    fn submit(&self, cancel: Arc<AtomicBool>, run: CurveJobRun) -> bool {
        // 先占位再发送：worker 可能在 try_send 返回前就出队并减计数，
        // 后加会导致 queued 下溢成 u64::MAX。
        self.counters.queued.fetch_add(1, Ordering::Relaxed);
        match self.tx.try_send(CurveJob { cancel, run }) {
            Ok(()) => {
                self.counters.submitted.fetch_add(1, Ordering::Relaxed);
                true
            }
            Err(TrySendError::Full(_)) => {
                self.counters.queued.fetch_sub(1, Ordering::Relaxed);
                self.counters.rejected_full.fetch_add(1, Ordering::Relaxed);
                false
            }
            Err(TrySendError::Disconnected(_)) => {
                self.counters.queued.fetch_sub(1, Ordering::Relaxed);
                false
            }
        }
    }

    fn has_capacity(&self) -> bool {
        self.counters.queued.load(Ordering::Relaxed) < self.capacity as u64
    }

    fn stats(&self) -> CurveWorkerStats {
        CurveWorkerStats {
            submitted: self.counters.submitted.load(Ordering::Relaxed),
            rejected_full: self.counters.rejected_full.load(Ordering::Relaxed),
            executed: self.counters.executed.load(Ordering::Relaxed),
            skipped_cancelled: self.counters.skipped_cancelled.load(Ordering::Relaxed),
            queued: self.counters.queued.load(Ordering::Relaxed),
        }
    }
}

fn global_worker() -> Option<&'static CurveWorker> {
    static WORKER: OnceLock<Option<CurveWorker>> = OnceLock::new();
    WORKER
        .get_or_init(|| CurveWorker::spawn(QUEUE_CAPACITY, "yinhe-am-curve"))
        .as_ref()
}

pub(super) fn submit_curve_job(cancel: Arc<AtomicBool>, job: CurveJobRun) -> bool {
    global_worker().is_some_and(|worker| worker.submit(cancel, job))
}

/// 队列是否还有空位；无空位时 UI 不应复制窗口事件再提交。
pub(super) fn can_submit_curve_job() -> bool {
    global_worker().is_some_and(CurveWorker::has_capacity)
}

/// 世界曲线后台 worker 累计统计（观测/测试用）。
pub fn curve_worker_stats() -> CurveWorkerStats {
    global_worker().map(CurveWorker::stats).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn wait_until(mut done: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "等待 worker 状态超时");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn bounded_queue_rejects_when_full_and_recovers() {
        let worker = CurveWorker::spawn(2, "test-am-worker").expect("spawn worker");
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (done_tx, done_rx) = mpsc::channel::<u32>();
        let done0 = done_tx.clone();

        assert!(worker.submit(
            Arc::new(AtomicBool::new(false)),
            Box::new(move || {
                started_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                done0.send(0).unwrap();
            })
        ));
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        for id in 1..=2u32 {
            let done = done_tx.clone();
            assert!(worker.submit(
                Arc::new(AtomicBool::new(false)),
                Box::new(move || done.send(id).unwrap())
            ));
        }
        let rejected: CurveJobRun = Box::new(|| panic!("队列满时不应接收任务"));
        assert!(!worker.submit(Arc::new(AtomicBool::new(false)), rejected));
        let stats = worker.stats();
        assert_eq!(stats.submitted, 3);
        assert_eq!(stats.rejected_full, 1);
        assert_eq!(stats.queued, 2);

        release_tx.send(()).unwrap();
        for expected in 0..=2u32 {
            assert_eq!(
                done_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                expected
            );
        }
        let done = done_tx.clone();
        assert!(worker.submit(
            Arc::new(AtomicBool::new(false)),
            Box::new(move || done.send(3).unwrap())
        ));
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(2)).unwrap(), 3);
        wait_until(|| worker.stats().executed == 4);
        let stats = worker.stats();
        assert_eq!(stats.executed, 4);
        assert_eq!(stats.skipped_cancelled, 0);
    }

    #[test]
    fn cancelled_queued_job_is_skipped_before_running() {
        let worker = CurveWorker::spawn(2, "test-am-worker-cancel").expect("spawn worker");
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (done_tx, done_rx) = mpsc::channel::<u32>();
        let done0 = done_tx.clone();

        assert!(worker.submit(
            Arc::new(AtomicBool::new(false)),
            Box::new(move || {
                started_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                done0.send(0).unwrap();
            })
        ));
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let cancel = Arc::new(AtomicBool::new(true));
        assert!(worker.submit(
            Arc::clone(&cancel),
            Box::new(|| panic!("已取消的排队任务不应执行"))
        ));
        let done_sentinel = done_tx.clone();
        assert!(worker.submit(
            Arc::new(AtomicBool::new(false)),
            Box::new(move || done_sentinel.send(1).unwrap())
        ));
        release_tx.send(()).unwrap();
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(2)).unwrap(), 0);
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(2)).unwrap(), 1);
        wait_until(|| {
            let s = worker.stats();
            s.executed == 2 && s.skipped_cancelled == 1
        });
        let stats = worker.stats();
        assert_eq!(stats.executed, 2);
        assert_eq!(stats.skipped_cancelled, 1);
        assert_eq!(stats.queued, 0);
    }
}
